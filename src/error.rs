//! Typed errors and the process outcome, replacing stringly-typed results and
//! magic exit codes.

use crate::format::plist::CurrentBytes;
use crate::format::{FormatKind, ParseFailure, MAX_EXPANDED_BYTES};
use crate::hook::{EncodeMismatch, Hook, HookFailure};
use crate::mode::{special_bit_names, SETGID};
use crate::render::{escape_debug, show_path};
use crate::warning::DiagnosticPath;
use std::fmt;
use std::path::{Path, PathBuf};

/// The run input a read is for; it picks the words of that read's errors. What is
/// wrong with an unusable DESIRED or TARGET ends the run in that input's own
/// refusal; an unusable BASE is only reported, through [`Error::what_is_wrong`],
/// and set aside.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    Target,
    Desired,
    Base,
}

/// A reconcile run that failed (always maps to exit code 1).
///
/// Parse and shape errors carry the format, so each message names the concrete
/// thing it expected (a JSON object, a plist dictionary, a YAML mapping) rather
/// than a generic catch-all, and the [`Role`] of the input, which picks the words.
#[derive(Debug)]
pub enum Error {
    /// The input in `role` parsed, but its root is not the format's mapping: a JSON
    /// object, a plist dictionary or a YAML mapping. (Unreachable for TOML, whose
    /// parsed document always has a table root.)
    NotMapping {
        role: Role,
        path: PathBuf,
        kind: FormatKind,
    },
    /// Writing the target failed.
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    /// TARGET changed between read and write, or was found emptied after an earlier
    /// pass read content, on every pass, so nothing was written.
    TargetKeptChanging { path: PathBuf, passes: usize },
    /// Reading `path` failed with an I/O error: a byte-format file (including its
    /// symlink check) or a `directory` tree entry.
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The extended attributes of a managed `directory` entry could not be read.
    /// Refused: taken for none, they would be dropped or left behind unnoticed.
    ReadXattrs {
        path: PathBuf,
        source: std::io::Error,
    },
    /// Writing to stdout (`--stdout` or `--diff`) failed.
    StdoutWrite(std::io::Error),
    /// The input in `role` exists at `path` but does not parse as its format.
    /// Distinct from "absent": an absent TARGET is legitimately reconciled as empty,
    /// but treating an unreadable one that way would replace a file full of
    /// app-owned data with DESIRED alone.
    Unreadable {
        role: Role,
        path: PathBuf,
        kind: FormatKind,
        failure: ParseFailure,
    },
    /// DESIRED is absent or empty, as opposed to present and unparseable.
    DesiredAbsent { path: PathBuf, kind: FormatKind },
    /// The plist serializer failed.
    PlistSerialize(plist::Error),
    /// A value at `path` holds a character XML 1.0 cannot represent, so writing
    /// the target as XML would produce a file no conforming parser can read. The
    /// write is refused; `--plist-format binary` carries the value as-is.
    PlistXmlUnrepresentable {
        path: String,
        character: char,
        /// What the target held, so the refusal can say why nothing carried over.
        current: CurrentBytes,
    },
    /// A UID at `path`, which only a binary plist can hold, in a run writing XML.
    PlistUidInXml { path: String },
    /// A date at `path` is so far from the epoch that flooring it overflows, so
    /// the XML this run would write cannot hold it. Unreachable through the plist
    /// parsers; refused rather than emitted as the fractional date an XML parser
    /// rejects.
    PlistDateOutOfRange { path: String },
    /// A target that `kind`'s writer edits in place can't be written without
    /// risking corruption, so the write was refused. One variant serves every
    /// in-place format, so their refusals read alike.
    UnsafeEdit { kind: FormatKind, refusal: Refusal },
    /// TARGET's and DESIRED's root elements differ. A document holds one, so the
    /// result could not be written as XML.
    XmlRootMismatch {
        target: String,
        desired: String,
        target_path: PathBuf,
        desired_path: PathBuf,
    },
    /// DESIRED's XML element at `path` is `xsi:nil` and holds content, which a
    /// nil element cannot.
    XmlNilBesideContent { path: DiagnosticPath },
    /// A directory-mode tree entry is a type we can't reconcile (FIFO, socket,
    /// device, ...).
    UnsupportedFileType(PathBuf),
    /// A directory-mode entry's filename is not valid UTF-8 (so it can't be a
    /// `String` key and wouldn't round-trip).
    NonUtf8Name(PathBuf),
    /// A `directory` target path exists but is not a directory, or one inside it that was
    /// read as a directory no longer is one when something in it is to be changed.
    NotDirectory(PathBuf),
    /// A directory-mode file attribute (mode/uid/gid) held a value that could not
    /// be parsed back to a number.
    InvalidAttribute { path: PathBuf, key: String },
    /// A directory-mode entry's mode was set, but the system kept a different one:
    /// chmod(2) silently drops setgid for a group the caller is not in. Refused so
    /// the lost bit is reported rather than passed over.
    ModeNotKept {
        path: PathBuf,
        wanted: u32,
        kept: u32,
    },
    /// DESIRED declares a path as a file/symlink, but replacing the target directory
    /// there would delete content not under management: entries BASE doesn't list,
    /// or under `--no-prune` the directory itself. The run is refused.
    AppDirWouldBeDeleted(PathBuf),
    /// A `directory` DESIRED path does not exist.
    MissingDesiredDirectory(PathBuf),
    /// Internal invariant: a directory tree contained a node it never can (an array
    /// node, or a non-map root). Kept as a typed error rather than a panic.
    DirectoryTreeInvariant,
    /// Two sibling names would be one file; refused rather than landing one.
    NameCollision { dir: PathBuf, a: String, b: String },
    /// A `directory` tree is nested deeper than the supported limit
    /// (refused rather than risk a stack overflow).
    TreeTooDeep(PathBuf),
    /// TARGET is a symlink, and writing it would replace the link with a regular
    /// file; `--follow-symlinks` writes through it instead.
    SymlinkTarget(PathBuf),
    /// TARGET's symlink chain is too long to be anything but a loop.
    SymlinkLoop(PathBuf),
    /// TARGET's symlink chain ends in a directory that does not exist.
    SymlinkDangling { link: PathBuf, missing: PathBuf },
    /// Writing the file a symlinked TARGET resolves to failed.
    WriteThroughSymlink {
        link: PathBuf,
        resolved: PathBuf,
        source: std::io::Error,
    },
    /// The `hook` program for TARGET at `target` failed, or printed nothing for
    /// input that holds something, so nothing was written.
    Hook {
        hook: Hook,
        program: PathBuf,
        target: PathBuf,
        failure: HookFailure,
    },
    /// The `--decode` program does not turn what the `--encode` program printed for
    /// TARGET at `target` back into the reconciled document, so nothing was written.
    EncodeCheck {
        encode: PathBuf,
        decode: PathBuf,
        target: PathBuf,
        mismatch: Box<EncodeMismatch>,
    },
}

impl Error {
    /// A read failure at `path` ([`Error::Read`]).
    pub fn read(path: &Path, source: std::io::Error) -> Error {
        Error::Read {
            path: path.to_path_buf(),
            source,
        }
    }

    /// A failure to read the extended attributes of `path` ([`Error::ReadXattrs`]).
    pub fn read_xattrs(path: &Path, source: std::io::Error) -> Error {
        Error::ReadXattrs {
            path: path.to_path_buf(),
            source,
        }
    }

    /// A write failure at `path` ([`Error::Write`]).
    pub fn write(path: &Path, source: std::io::Error) -> Error {
        Error::Write {
            path: path.to_path_buf(),
            source,
        }
    }

    /// What is wrong with the file this error is about, without the refusal an
    /// unreadable or non-mapping TARGET gets: the reason a BASE, which is never
    /// written, was set aside, and the start of that refusal.
    pub(crate) fn what_is_wrong(&self) -> String {
        match self {
            Error::Unreadable {
                path,
                kind,
                failure,
                ..
            } => fmt::from_fn(|f| {
                write!(f, "{} ", show_path(path))?;
                write_reason(f, *kind, failure, "exists but ")
            })
            .to_string(),
            Error::NotMapping { path, kind, .. } => format!(
                "{} is valid {} but its root is not {}",
                show_path(path),
                kind.name(),
                kind.mapping_name()
            ),
            other => other.to_string(),
        }
    }
}

/// Why an in-place writer refused, and the key path it refused at, if it knows one.
#[derive(Debug)]
pub struct Refusal {
    pub why: &'static str,
    pub at: Option<DiagnosticPath>,
}

impl Refusal {
    pub(crate) fn because(why: &'static str) -> Refusal {
        Refusal { why, at: None }
    }

    pub(crate) fn at(self, path: DiagnosticPath) -> Refusal {
        Refusal {
            at: Some(path),
            ..self
        }
    }

    /// The refusal of a `kind` write.
    fn write(&self, f: &mut fmt::Formatter<'_>, kind: FormatKind) -> fmt::Result {
        write!(f, "cannot safely edit this {}", kind.name())?;
        if let Some(path) = &self.at {
            write!(f, " at `{}`", path.render(kind.path_sep()))?;
        }
        write!(
            f,
            ": {}; aborting rather than risk corrupting the file",
            self.why
        )
    }
}

/// The refusal of a `hook` program that failed for TARGET at `target`: what went
/// wrong, then the program's own stderr, if it printed any.
fn write_hook_refusal(
    f: &mut fmt::Formatter<'_>,
    hook: Hook,
    program: &Path,
    target: &Path,
    failure: &HookFailure,
) -> fmt::Result {
    let flag = hook.flag();
    let (program, target) = (show_path(program), show_path(target));
    let stderr = match failure {
        HookFailure::Io(e) => {
            return write!(
                f,
                "{flag} {program} could not be run for {target}: {e}; nothing was written"
            )
        }
        HookFailure::Failed { status, stderr } => {
            write!(
                f,
                "{flag} {program} failed for {target} ({status}); nothing was written"
            )?;
            stderr
        }
        HookFailure::PrintedNothing { status, stderr } => {
            match hook {
                Hook::Decode => write!(
                    f,
                    "{flag} {program} printed nothing for {target}, which holds something \
                     ({status}); refusing to treat it as empty, which would replace it with \
                     DESIRED"
                )?,
                Hook::Encode => write!(
                    f,
                    "{flag} {program} printed nothing for {target}'s reconciled document \
                     ({status}); refusing to empty the file, so nothing was written"
                )?,
            }
            stderr
        }
    };
    write_stderr(f, stderr)
}

/// The refusal of what `encode` printed for TARGET at `target`, which `decode` does
/// not turn back into the reconciled document.
fn write_encode_check_refusal(
    f: &mut fmt::Formatter<'_>,
    encode: &Path,
    decode: &Path,
    target: &Path,
    mismatch: &EncodeMismatch,
) -> fmt::Result {
    write!(
        f,
        "--encode {} made bytes for {} that --decode {} does not turn back into the \
         reconciled document: ",
        show_path(encode),
        show_path(target),
        show_path(decode)
    )?;
    let stderr: &[u8] = match mismatch {
        EncodeMismatch::Decode(HookFailure::Io(e)) => {
            write!(f, "it could not be run: {e}")?;
            &[]
        }
        EncodeMismatch::Decode(HookFailure::Failed { status, stderr }) => {
            write!(f, "it failed ({status})")?;
            stderr
        }
        EncodeMismatch::Decode(HookFailure::PrintedNothing { status, stderr }) => {
            write!(f, "it printed nothing ({status})")?;
            stderr
        }
        EncodeMismatch::Unreadable { kind, failure } => {
            f.write_str("what it printed ")?;
            write_reason(f, *kind, failure, "")?;
            &[]
        }
        EncodeMismatch::OtherDocument => {
            f.write_str("it printed another document")?;
            &[]
        }
    };
    f.write_str(
        "; nothing was written. Pass --no-encode-check if the two are not meant to undo \
         each other",
    )?;
    write_stderr(f, stderr)
}

/// The end of a refusal that quotes a program's `stderr`, if it printed any.
fn write_stderr(f: &mut fmt::Formatter<'_>, stderr: &[u8]) -> fmt::Result {
    let stderr = String::from_utf8_lossy(stderr);
    let stderr = stderr.trim_end();
    if !stderr.is_empty() {
        write!(f, ". Its stderr:\n{stderr}")?;
    }
    Ok(())
}

/// Why a `kind` file could not be read, as the middle of a refusal. `exists`
/// leads the two reasons that do not start by calling the file valid.
fn write_reason(
    f: &mut fmt::Formatter<'_>,
    kind: FormatKind,
    failure: &ParseFailure,
    exists: &str,
) -> fmt::Result {
    let name = kind.name();
    match failure {
        ParseFailure::Syntax(detail) => write!(f, "{exists}is not valid {name} ({detail})"),
        ParseFailure::TooDeep => {
            let (depth, unit) = kind.depth();
            write!(
                f,
                "{exists}nests deeper than the {depth} {unit} config-graft reads"
            )
        }
        ParseFailure::TooLarge => write!(
            f,
            "{exists}expands past the {} MiB config-graft reads once each value it \
             shares is copied into every place that uses it",
            MAX_EXPANDED_BYTES >> 20
        ),
        ParseFailure::Unsupported(what) => write!(
            f,
            "is valid {name} but config-graft cannot reconcile {what}"
        ),
        ParseFailure::IntegerOutOfRange { path, .. } => write!(
            f,
            "is valid {name} but its integer at `{}` is outside the 64-bit \
             range config-graft holds integers in",
            path.render(kind.path_sep())
        ),
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotMapping {
                role: Role::Desired,
                path,
                kind,
            } => write!(
                f,
                "DESIRED must be {}: {}",
                kind.root_mapping(),
                show_path(path)
            ),
            Error::NotMapping {
                role: Role::Target, ..
            } => write!(
                f,
                "{}; refusing, because there is nothing to merge the managed keys into.",
                self.what_is_wrong()
            ),
            Error::NotMapping {
                role: Role::Base, ..
            }
            | Error::Unreadable {
                role: Role::Base, ..
            } => f.write_str(&self.what_is_wrong()),
            Error::Write { path, source } => write!(f, "writing {}: {source}", show_path(path)),
            Error::TargetKeptChanging { path, passes } => write!(
                f,
                "{} did not settle in {passes} passes: each found it changed between \
                 config-graft's read and its write, or emptied after an earlier pass read \
                 it; another process kept modifying it, so it was left untouched",
                show_path(path)
            ),
            Error::Read { path, source } => write!(f, "reading {}: {source}", show_path(path)),
            Error::ReadXattrs { path, source } => write!(
                f,
                "reading the extended attributes of {}: {source}",
                show_path(path)
            ),
            Error::StdoutWrite(e) => write!(f, "writing to stdout: {e}"),
            Error::Unreadable {
                role: Role::Desired,
                path,
                kind,
                failure,
            } => {
                write!(f, "DESIRED at {} ", show_path(path))?;
                write_reason(f, *kind, failure, "")?;
                f.write_str("; nothing was written.")
            }
            Error::Unreadable {
                role: Role::Target, ..
            } => write!(
                f,
                "{}; refusing to treat it as empty, which would replace it with \
                 DESIRED. Fix or remove the file.",
                self.what_is_wrong()
            ),
            Error::DesiredAbsent { path, kind } => write!(
                f,
                "DESIRED at {} does not exist or is empty, so there is no {} to \
                 reconcile toward.",
                show_path(path),
                kind.name()
            ),
            Error::PlistSerialize(e) => write!(f, "serializing plist: {e}"),
            Error::PlistXmlUnrepresentable {
                path,
                character,
                current,
            } => {
                write!(
                    f,
                    "`{path}` contains U+{:04X}, which XML 1.0 cannot represent at all, \
                     so this run cannot write XML; pass --plist-format binary to keep the value",
                    *character as u32
                )?;
                // A value the target already holds is passed through instead of
                // refused, so say when the target was in no position to license one.
                // Nothing to say for an absent target (it holds nothing) or an XML
                // one (it holds this value nowhere the result keeps).
                match current {
                    CurrentBytes::Binary => f.write_str(
                        ". The target is a binary plist, so nothing it holds counts as \
                         already written -- drop --plist-format xml to keep it binary",
                    ),
                    CurrentBytes::Unrecognized => f.write_str(
                        ". The target was not recognized as an XML plist, so nothing it \
                         holds counts as already written; a comment or processing \
                         instruction ahead of its `<?xml` declaration is recognized, \
                         anything else is not",
                    ),
                    CurrentBytes::Absent | CurrentBytes::Xml => Ok(()),
                }
            }
            Error::PlistUidInXml { path } => write!(
                f,
                "`{path}` holds a UID, which an XML plist cannot represent, so this run \
                 cannot write XML; pass --plist-format binary (or set `binary = true`) \
                 to keep it"
            ),
            Error::PlistDateOutOfRange { path } => write!(
                f,
                "the date at `{path}` falls outside the years an XML plist can \
                 render (0 to 9999); pass --plist-format binary to write it unchanged"
            ),
            Error::UnsafeEdit { kind, refusal } => refusal.write(f, *kind),
            Error::XmlRootMismatch {
                target,
                desired,
                target_path,
                desired_path,
            } => write!(
                f,
                "TARGET at {} has the root element <{}> but DESIRED at {} has <{}>; an XML \
                 document has one root element, so there is nothing to merge DESIRED into",
                show_path(target_path),
                escape_debug(target),
                show_path(desired_path),
                escape_debug(desired)
            ),
            Error::XmlNilBesideContent { path } => write!(
                f,
                "DESIRED's element `{}` is xsi:nil and holds content, which a nil element \
                 cannot; drop one or the other",
                path.render(FormatKind::Xml.path_sep())
            ),
            Error::UnsupportedFileType(p) => write!(
                f,
                "unsupported file type (not a regular file, directory, or symlink): {}",
                show_path(p)
            ),
            Error::NonUtf8Name(p) => {
                write!(f, "filename is not valid UTF-8: {}", show_path(p))
            }
            Error::NotDirectory(p) => write!(f, "not a directory: {}", show_path(p)),
            Error::InvalidAttribute { path, key } => {
                write!(f, "invalid {key} attribute value for {}", show_path(path))
            }
            Error::ModeNotKept { path, wanted, kept } => {
                let dropped = wanted & !kept;
                write!(
                    f,
                    "{}: the system kept mode {kept:04o} instead of {wanted:04o}, dropping {}",
                    show_path(path),
                    special_bit_names(dropped)
                )?;
                if dropped & SETGID != 0 {
                    f.write_str(", as it does for a group this user is not in")?;
                }
                f.write_str("; refusing, since this user cannot give it that mode")
            }
            Error::MissingDesiredDirectory(p) => {
                write!(f, "DESIRED directory does not exist: {}", show_path(p))
            }
            Error::DirectoryTreeInvariant => {
                f.write_str("internal error: unexpected directory-tree node")
            }
            Error::NameCollision { dir, a, b } => write!(
                f,
                "entries {a:?} and {b:?} in {} would be one file on this filesystem; \
                 refusing",
                show_path(dir)
            ),
            Error::TreeTooDeep(p) => {
                write!(f, "directory tree nested too deeply at {}", show_path(p))
            }
            Error::SymlinkTarget(link) => write!(
                f,
                "{} is a symlink, and writing it would replace the link with a regular \
                 file; pass --follow-symlinks to write the file it points to instead",
                show_path(link)
            ),
            Error::SymlinkLoop(link) => {
                write!(f, "{}: too many levels of symbolic links", show_path(link))
            }
            Error::SymlinkDangling { link, missing } => write!(
                f,
                "{} points into {}, which is not an existing directory; refusing to create it",
                show_path(link),
                show_path(missing)
            ),
            Error::WriteThroughSymlink {
                link,
                resolved,
                source,
            } => write!(
                f,
                "writing {} (through symlink {}): {source}",
                show_path(resolved),
                show_path(link)
            ),
            Error::Hook {
                hook,
                program,
                target,
                failure,
            } => write_hook_refusal(f, *hook, program, target, failure),
            Error::EncodeCheck {
                encode,
                decode,
                target,
                mismatch,
            } => write_encode_check_refusal(f, encode, decode, target, mismatch),
            Error::AppDirWouldBeDeleted(p) => write!(
                f,
                "refusing to replace directory {} with a file or symlink: that would \
                 delete content config-graft doesn't manage here (entries BASE doesn't \
                 list, or under --no-prune the directory itself); remove it by hand to \
                 proceed",
                show_path(p)
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Write { source, .. }
            | Error::Read { source, .. }
            | Error::ReadXattrs { source, .. }
            | Error::WriteThroughSymlink { source, .. } => Some(source),
            Error::StdoutWrite(e)
            | Error::Hook {
                failure: HookFailure::Io(e),
                ..
            } => Some(e),
            Error::EncodeCheck { mismatch, .. } => match &**mismatch {
                EncodeMismatch::Decode(HookFailure::Io(e)) => Some(e),
                _ => None,
            },
            Error::PlistSerialize(e) => Some(e),
            _ => None,
        }
    }
}

/// A successful run's result, mapped to a process exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Applied (or already up to date).
    Applied,
    /// `--check`: applying would change the target; nothing was written.
    WouldChange,
}

impl From<Outcome> for std::process::ExitCode {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Applied => std::process::ExitCode::SUCCESS,
            Outcome::WouldChange => std::process::ExitCode::from(3),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Error, Refusal, Role};
    use crate::format::FormatKind;
    use crate::hook::{EncodeMismatch, HookFailure};
    use crate::warning::Step;

    #[test]
    fn an_unsafe_edit_says_why_and_where() {
        let path = ["a", "b"]
            .map(|key| Step::Key(key.to_string()))
            .into_iter()
            .collect();
        assert_eq!(
            Error::UnsafeEdit {
                kind: FormatKind::Toml,
                refusal: Refusal::because("x happened").at(path)
            }
            .to_string(),
            "cannot safely edit this TOML at `a.b`: x happened; aborting rather than risk \
             corrupting the file"
        );
        assert_eq!(
            Error::UnsafeEdit {
                kind: FormatKind::Yaml,
                refusal: Refusal::because("y happened")
            }
            .to_string(),
            "cannot safely edit this YAML: y happened; aborting rather than risk \
             corrupting the file"
        );
    }

    #[test]
    fn a_desired_root_of_the_wrong_shape_names_what_the_format_expected() {
        let rendered = |kind: FormatKind| {
            Error::NotMapping {
                role: Role::Desired,
                path: PathBuf::from("d"),
                kind,
            }
            .to_string()
        };
        assert_eq!(
            rendered(FormatKind::Json),
            "DESIRED must be a JSON object: d"
        );
        assert_eq!(
            rendered(FormatKind::Plist),
            "DESIRED must be a plist dictionary: d"
        );
        assert_eq!(
            rendered(FormatKind::Yaml),
            "DESIRED must be a YAML mapping: d"
        );
        assert_eq!(
            rendered(FormatKind::Toml),
            "DESIRED must be a TOML table: d"
        );
    }

    #[test]
    fn a_failed_decode_check_keeps_the_io_error_as_its_source() {
        use std::error::Error as _;

        let source_of = |mismatch| {
            Error::EncodeCheck {
                encode: "encode".into(),
                decode: "decode".into(),
                target: "app.json.gz".into(),
                mismatch: Box::new(mismatch),
            }
            .source()
            .map(ToString::to_string)
        };
        let unstarted = HookFailure::Io(std::io::Error::other("no such program"));
        assert_eq!(
            source_of(EncodeMismatch::Decode(unstarted)).as_deref(),
            Some("no such program")
        );
        assert_eq!(source_of(EncodeMismatch::OtherDocument), None);
    }
}
