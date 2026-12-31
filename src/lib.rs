use std::io::Write;
use std::path::PathBuf;
use std::process;

use clap::builder::{OsStringValueParser, TypedValueParser};
use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand};

mod backend;
mod error;
mod format;
mod hook;
mod mode;
mod number;
mod reconcile;
mod render;
mod run;
mod symlink;
#[cfg(test)]
mod test_support;
mod value;
mod warning;
mod write;
use backend::{Backend, ByteBackend, Directory};
use format::directory::{AttrPolicy, XattrScope};
use format::{Format, FormatKind, Indent, Json, Plist, PlistFormat, Toml, Xml, Yaml};
use hook::Hooks;
use reconcile::{KeptKeys, ManagedPath, MergeKeys};
use run::Disposition;
use symlink::SymlinkPolicy;

/// Three-way reconcile for app-owned JSON, plist, YAML, TOML, and XML files, or a
/// directory tree.
///
/// config-graft merges DESIRED, the keys you manage, into TARGET, a file the
/// application also writes, and leaves the app's own keys alone. A key dropped from
/// DESIRED is pruned only if TARGET still holds its value from BASE, the DESIRED
/// applied last time, so an edit the user made survives. The subcommand names the
/// format (directory for a whole tree) and takes only the flags that apply to it.
///
/// In a file, keys keep TARGET's order, and keys new to it are appended in
/// DESIRED's order; in TOML, table sections stay after the plain keys.
///
/// Exit status: 0 on success, 1 on an error, 2 on a usage error, and 3 under --check
/// when a change is pending.
#[derive(Parser)]
#[command(name = "config-graft", version)]
pub(crate) struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// The reconcile format, selected as a subcommand. Each variant exposes only the
/// flags relevant to its format, so an unsupported flag/format pairing is a clap
/// usage error rather than a runtime check.
#[derive(Subcommand)]
enum Command {
    /// Reconcile a JSON file.
    ///
    /// TARGET, DESIRED and BASE are JSON files with an object at the root. The output
    /// is pretty-printed, and numbers keep their source spelling while comparing by
    /// value.
    #[command(mut_args(byte_help(FormatKind::Json)))]
    Json(JsonArgs),
    /// Reconcile a YAML file, keeping its comments.
    ///
    /// The file is edited in place, so comments and formatting survive wherever
    /// nothing changes, in the unchanged elements of a changed list too. Values
    /// are typed by YAML 1.2, so `True` is a bool, and `yes` a string. A key
    /// that is a number or bool is read as a string (`200` as `"200"`) and
    /// keeps its spelling; a key added beside keys that are all numbers or
    /// bools of one kind is written as one of them, and otherwise as a string.
    /// Custom tags, null and collection keys and multi-document files are
    /// refused, as is an edit that would change what an alias resolves to.
    /// Outside a list, an alias to a non-empty mapping can't be edited inside.
    #[command(mut_args(byte_help(FormatKind::Yaml)))]
    Yaml(ByteArgs),
    /// Reconcile a TOML file, keeping its comments.
    ///
    /// The file is edited in place, so comments and formatting survive wherever
    /// nothing changes. An edit that can't be made safely is refused.
    #[command(mut_args(byte_help(FormatKind::Toml)))]
    Toml(ByteArgs),
    /// Reconcile a plist file.
    ///
    /// Reads XML and binary plists, and by default writes the encoding the target
    /// already has. An XML write floors dates to whole seconds and refuses to
    /// introduce a character XML cannot carry.
    #[command(mut_args(byte_help(FormatKind::Plist)))]
    Plist(PlistArgs),
    /// Reconcile an XML file.
    ///
    /// An element is a map of its child elements, its attributes as @name keys and,
    /// beside attributes, its text as #text; a text-only element is a value, and a
    /// DOCTYPE is the value !DOCTYPE beside the root element. A name
    /// repeated among siblings is a list in all three inputs, as is one named by
    /// --list, or one whose every element carries the field of a --merge-key that
    /// applies there. Text beside child elements, an internal DTD subset, an
    /// encoding other than UTF-8 and a plist are refused.
    #[command(mut_args(byte_help(FormatKind::Xml)))]
    Xml(XmlArgs),
    /// Reconcile a directory tree rather than a single file.
    ///
    /// TARGET, DESIRED and BASE are directories. Files the app created are kept, and
    /// files dropped from DESIRED are pruned unless they changed. Each file's and
    /// subdirectory's mode, owner and extended attributes are reconciled with it,
    /// narrowed by --no-owner and --xattrs, and the TARGET directory's own attributes
    /// only with --manage-root. Symlinks are never followed.
    Directory(DirArgs),
}

/// A path argument that may be empty, which clap's own `PathBuf` parser refuses: an
/// empty BASE means "no BASE".
fn path_allowing_empty() -> impl TypedValueParser<Value = PathBuf> {
    OsStringValueParser::new().map(PathBuf::from)
}

/// BASE and the flags common to every format (byte formats and the directory tree
/// alike). TARGET and DESIRED are declared by each subcommand's own args, ahead of
/// this flatten, so their help can say file or directory.
#[derive(Args)]
pub(crate) struct CommonArgs {
    /// Path to the DESIRED applied last time; enables pruning. Optional. An empty
    /// value is treated the same as omitting it (no pruning), and so is one that
    /// cannot be read, which is reported on stderr.
    #[arg(value_parser = path_allowing_empty())]
    pub(crate) base: Option<PathBuf>,

    /// The DESIRED applied last time, as a flag (alternative to the positional
    /// BASE).
    #[arg(
        long = "base",
        value_name = "PATH",
        conflicts_with = "base",
        value_parser = path_allowing_empty()
    )]
    pub(crate) base_flag: Option<PathBuf>,

    /// Deep-merge only; never prune what DESIRED dropped since BASE.
    #[arg(long = "no-prune")]
    pub(crate) no_prune: bool,

    /// Print a human-readable diff of the changes.
    #[arg(long)]
    pub(crate) diff: bool,

    /// Exit 3 if applying would change TARGET; leave TARGET untouched.
    #[arg(long)]
    pub(crate) check: bool,
}

/// Flags shared by the byte formats (JSON/YAML/TOML/plist/XML): single-file output
/// shaping that has no meaning for a directory tree.
#[derive(Args)]
pub(crate) struct ByteArgs {
    /// File to reconcile, in place; created with its parents if missing.
    target: PathBuf,

    // No doc comment: its help comes from `byte_help`, and the `long_help` a
    // multi-paragraph doc comment sets would override it on `--help` and in the man
    // page.
    desired: PathBuf,

    #[command(flatten)]
    common: CommonArgs,

    /// Write the result to stdout; do not modify TARGET. With --check, still print
    /// it, and exit 3 if TARGET would change.
    #[arg(long)]
    stdout: bool,

    /// When TARGET is a symlink, write the file it resolves to. Reading always
    /// follows the link; this flag governs only the write. Without it, a write to a
    /// symlinked TARGET is refused rather than replacing the link.
    #[arg(long = "follow-symlinks")]
    follow_symlinks: bool,

    // No doc comment, for the reason `desired` has none.
    #[arg(long = "merge-key", value_name = "[PATH=]FIELD")]
    merge_key: Vec<String>,

    // No doc comment, for the reason `desired` has none.
    #[arg(long, value_name = "PATH")]
    keep: Vec<String>,

    /// Program that turns TARGET's bytes into the document to reconcile, for a file
    /// the app wraps in something this format's parser can't read (compression, a
    /// banner, a version header). It gets the bytes on stdin and prints the document
    /// on stdout. It is not run for a TARGET that is missing or holds only
    /// whitespace, after a byte-order mark or not, which is a first apply. A run is
    /// refused, and TARGET left untouched, when it exits non-zero or prints nothing.
    /// Run directly, not through a shell, with no arguments and config-graft's environment and working
    /// directory, plus CONFIG_GRAFT_HOOK (decode or encode), CONFIG_GRAFT_FORMAT (the
    /// subcommand), CONFIG_GRAFT_TARGET (TARGET as given), CONFIG_GRAFT_TARGET_RESOLVED
    /// (the file the write lands on under --follow-symlinks, else TARGET),
    /// CONFIG_GRAFT_FIRST_APPLY (1 when TARGET is missing or only whitespace, else 0)
    /// and CONFIG_GRAFT_ORIGINAL (a private copy of TARGET's bytes as read, empty when
    /// it is missing). It runs once more on what --encode printed, to check it. It
    /// needs --encode, since a write would otherwise replace the wrapped file with the
    /// bare document; to do that on purpose, pass cat and --no-encode-check.
    #[arg(long, value_name = "PROG", requires = "encode")]
    decode: Option<PathBuf>,

    /// Program that turns the reconciled document back into the bytes to write: it
    /// gets the document on stdin and prints the bytes on stdout, and finds TARGET's
    /// bytes as read in the file CONFIG_GRAFT_ORIGINAL names, to put back what
    /// --decode set aside. It runs only for bytes that are written, or printed by
    /// --stdout: not under --check alone, and not when there is nothing to write.
    /// TARGET is still replaced only while it holds what was read. A run is refused,
    /// and TARGET left untouched, when it exits non-zero or prints nothing for a
    /// document that holds something, or when --decode does not turn what it printed
    /// back into the reconciled document. Run as --decode is, with the same variables.
    #[arg(long, value_name = "PROG")]
    encode: Option<PathBuf>,

    /// Don't check what --encode printed. Without this, --decode is run on those bytes
    /// before they are written or printed, given them both on stdin and in the file
    /// CONFIG_GRAFT_ORIGINAL names, with CONFIG_GRAFT_FIRST_APPLY 0, while TARGET still
    /// holds the old ones; the run is refused, and TARGET left untouched, unless the
    /// result parses and holds the reconciled document's values, however it is laid
    /// out. Pass this for a pair that is not meant to round-trip.
    #[arg(long = "no-encode-check", requires = "decode")]
    no_encode_check: bool,
}

/// The help of `<DESIRED>`, `--merge-key` and `--keep` on the byte subcommand for
/// `format`: DESIRED names only that format's mapping, and the two flags' examples
/// join a path's keys with the separator its paths use. Applied with `mut_args`, which
/// edits each argument in place; `mut_arg` would move it last, behind BASE.
fn byte_help(format: FormatKind) -> impl FnMut(clap::Arg) -> clap::Arg {
    move |arg| match arg.get_id().as_str() {
        "desired" => arg.help(format!("Managed data to apply: {}", format.root_mapping())),
        "merge_key" => arg.help(merge_key_help(format)),
        "keep" => arg.help(keep_help(format)),
        _ => arg,
    }
}

/// `--merge-key`'s help on the byte subcommand for `format`, with what only that
/// format's does before the example.
fn merge_key_help(format: FormatKind) -> String {
    let sep = format.path_sep();
    let quoting = if format.quotes_keys() {
        format!(
            " A key in double quotes is a JSON string, taken literally: write one that \
             is empty, starts with a quote, or holds \"{sep}\", \"=\", \",\" or outer \
             spaces that way, such as 'x{sep}\"a{sep}b\"=name' in a shell."
        )
    } else {
        String::new()
    };
    format!(
        "Identify object-array elements by a field, so the array merge matches keyed \
         records (and merges their fields) instead of whole values. FIELD (or f1,f2, the \
         first present) applies to any array of objects; PATH=FIELD applies only to the \
         array at PATH, its full path from the document root (or, inside a matched \
         record, from that record) with segments joined by {joined_by}, as a warning or \
         --diff prints them. FIELD can name one nested in each record, its path from the \
         record written the same way (metadata{sep}name).{quoting} A PATH that names no \
         array in TARGET, DESIRED or BASE is reported on stderr, as is one whose array has \
         no element carrying FIELD, and a spec with no FIELD, with an empty PATH, or with \
         an empty key that is not quoted or a malformed quoted one in either, is a usage \
         error.{note} Repeatable, e.g. --merge-key name --merge-key spec{sep}containers=name",
        joined_by = format.path_sep_words(),
        note = format.merge_key_note(),
    )
}

/// `--keep`'s help on the byte subcommand for `format`.
fn keep_help(format: FormatKind) -> String {
    let sep = format.path_sep();
    let quoting = if format.quotes_keys() {
        format!(
            ", or in double quotes as a JSON string, for one that is empty, starts with a \
             quote or holds \"{sep}\", such as '\"a{sep}b\"' in a shell; a path a \
             warning or --diff prints is written this way"
        )
    } else {
        String::new()
    };
    format!(
        "Never prune the key at PATH, or anything under it, even when BASE holds it and \
         DESIRED does not: this hands a key to the app, with the value it has. It \
         protects the key from being removed, not from being overwritten: a value \
         DESIRED holds for it is still written on every run. PATH is the key's full \
         path from the document root, its keys joined by {joined_by} and taken exactly \
         as written{quoting}. One that runs into an array keeps the whole array, with a \
         warning when that stops a prune, and one that names no key is no error. An empty \
         PATH, or one with an empty key that is not quoted or a malformed quoted one, is a \
         usage error. Repeatable, e.g. --keep theme --keep ui{sep}font",
        joined_by = format.path_sep_words(),
    )
}

/// JSON: the byte flags plus JSON-only `--indent`.
#[derive(Args)]
pub(crate) struct JsonArgs {
    #[command(flatten)]
    byte: ByteArgs,

    /// Output indentation: a number of spaces, at most 255, or tab.
    #[arg(long, value_name = "N|tab", default_value_t)]
    indent: Indent,
}

/// plist: the byte flags plus plist-only `--plist-format`.
#[derive(Args)]
pub(crate) struct PlistArgs {
    #[command(flatten)]
    byte: ByteArgs,

    /// Which encoding to write: follow the target's own (default), xml, or binary.
    #[arg(
        long = "plist-format",
        value_enum,
        default_value_t,
        value_name = "ENCODING"
    )]
    plist_format: PlistFormat,
}

/// XML: the byte flags plus XML-only `--list`.
#[derive(Args)]
pub(crate) struct XmlArgs {
    #[command(flatten)]
    byte: ByteArgs,

    /// Treat the element at PATH as a list in every input, even where each holds it
    /// once, so its elements merge as a list's do rather than as one element's
    /// fields. PATH starts with the root element's name, names joined by a slash. A
    /// PATH that names no element below the root is reported on stderr. Repeatable.
    #[arg(long = "list", value_name = "PATH")]
    list: Vec<String>,
}

/// directory: the common flags plus the tree-only attribute controls.
#[derive(Args)]
pub(crate) struct DirArgs {
    /// Directory to reconcile, in place; created with its parents if missing.
    target: PathBuf,

    /// Directory tree to apply.
    desired: PathBuf,

    #[command(flatten)]
    common: CommonArgs,

    /// Also reconcile the TARGET directory's own attributes (mode, owner and
    /// xattrs), not just its contents.
    #[arg(long = "manage-root")]
    manage_root: bool,

    /// Don't reconcile file/directory ownership (uid/gid).
    #[arg(long = "no-owner")]
    no_owner: bool,

    /// Which extended attributes to reconcile: all (default), safe (a conservative
    /// allowlist that skips privileged and system namespaces), or none.
    #[arg(long = "xattrs", value_enum, default_value_t, value_name = "SCOPE")]
    xattrs: XattrScope,
}

/// The resolved options a [`Backend`] run reads, built from whichever subcommand
/// clap parsed: the flags every subcommand shares, and `flags`, the ones only its
/// backend has ([`ByteFlags`] or [`DirFlags`]).
pub(crate) struct RunArgs<F> {
    pub(crate) target: PathBuf,
    pub(crate) desired: PathBuf,
    /// BASE, from `--base` or the positional, or `None` when neither names a path.
    pub(crate) base: Option<PathBuf>,
    pub(crate) no_prune: bool,
    pub(crate) diff: bool,
    /// From `--check` and, for a byte format, `--stdout`.
    pub(crate) disposition: Disposition,
    pub(crate) flags: F,
}

/// The flags of the byte-format subcommand for `F`: those every byte format has,
/// and `format_flags`, those only `F`'s subcommand has.
pub(crate) struct ByteFlags<F: Format> {
    symlinks: SymlinkPolicy,
    merge_keys: MergeKeys,
    kept_keys: KeptKeys,
    hooks: Hooks,
    /// As given; [`Format::session`] settles them per pass.
    format_flags: F::Flags,
}

/// The flags of the `directory` subcommand.
pub(crate) struct DirFlags {
    manage_root: bool,
    policy: AttrPolicy,
}

impl<F> RunArgs<F> {
    /// BASE is resolved here, once: from `--base` or the positional (clap refuses
    /// both), and an empty path means no BASE. `stdout` is `--stdout`, which only the
    /// byte formats have, and settles the [`Disposition`] with `--check`.
    fn from_common(
        target: PathBuf,
        desired: PathBuf,
        common: CommonArgs,
        stdout: bool,
        flags: F,
    ) -> RunArgs<F> {
        let CommonArgs {
            base,
            base_flag,
            no_prune,
            diff,
            check,
        } = common;
        let disposition = match (stdout, check) {
            (true, check) => Disposition::Stdout { check },
            (false, true) => Disposition::Check,
            (false, false) => Disposition::Apply,
        };
        RunArgs {
            target,
            desired,
            base: base_flag.or(base).filter(|p| !p.as_os_str().is_empty()),
            no_prune,
            diff,
            disposition,
            flags,
        }
    }
}

/// Exit with a usage error (2) that says why `flag`'s value is invalid, worded as
/// clap words its own.
fn exit_invalid(flag: &str, reason: &str) -> ! {
    let message = format!(
        "invalid value for '{flag}': {reason}\n\n\
         For more information, try '--help'.\n"
    );
    clap::Error::raw(ErrorKind::ValueValidation, message).exit()
}

impl<F: Format> RunArgs<ByteFlags<F>> {
    /// A byte-format subcommand's run, given the flags only `F`'s subcommand has.
    ///
    /// Exits with a usage error (2), as clap does for a value it cannot parse, when
    /// a `--merge-key` or `--keep` is malformed. That is checked here rather
    /// than by a value parser because whether a PATH is well formed depends on the
    /// format's separator, and every byte format shares the flags.
    fn byte(byte: ByteArgs, format_flags: F::Flags) -> RunArgs<ByteFlags<F>> {
        let sep = F::KIND.path_sep();
        let merge_keys = MergeKeys::parse(&byte.merge_key, sep)
            .unwrap_or_else(|reason| exit_invalid("--merge-key <[PATH=]FIELD>", &reason));
        let kept_keys = KeptKeys::parse(&byte.keep, sep)
            .unwrap_or_else(|reason| exit_invalid("--keep <PATH>", &reason));
        let flags = ByteFlags {
            symlinks: if byte.follow_symlinks {
                SymlinkPolicy::Follow
            } else {
                SymlinkPolicy::Refuse
            },
            merge_keys,
            kept_keys,
            hooks: Hooks {
                decode: byte.decode,
                encode: byte.encode,
                check_encode: !byte.no_encode_check,
            },
            format_flags,
        };
        RunArgs::from_common(byte.target, byte.desired, byte.common, byte.stdout, flags)
    }
}

impl RunArgs<ByteFlags<Json>> {
    /// The `json` subcommand's run, with its `--indent`.
    fn json(args: JsonArgs) -> RunArgs<ByteFlags<Json>> {
        RunArgs::byte(args.byte, args.indent)
    }
}

impl RunArgs<ByteFlags<Plist>> {
    /// The `plist` subcommand's run, with its `--plist-format`.
    fn plist(args: PlistArgs) -> RunArgs<ByteFlags<Plist>> {
        RunArgs::byte(args.byte, args.plist_format)
    }
}

impl RunArgs<ByteFlags<Xml>> {
    /// The `xml` subcommand's run, with its `--list`.
    ///
    /// Exits with a usage error (2) when a `--list` path has an empty name in it,
    /// as a malformed `--merge-key` does.
    fn xml(args: XmlArgs) -> RunArgs<ByteFlags<Xml>> {
        let lists = args
            .list
            .iter()
            .map(|path| {
                let names: ManagedPath = path
                    .split(Xml::KIND.path_sep())
                    .map(|name| name.trim().to_string())
                    .collect();
                if names.iter().any(String::is_empty) {
                    exit_invalid(
                        "--list <PATH>",
                        &format!("{path:?} has an empty name in it"),
                    )
                }
                names
            })
            .collect();
        RunArgs::byte(args.byte, lists)
    }
}

impl RunArgs<DirFlags> {
    /// The `directory` subcommand's run. Its metadata policy manages everything by
    /// default, with `--no-owner` and `--xattrs` as opt-outs.
    fn dir(args: DirArgs) -> RunArgs<DirFlags> {
        let flags = DirFlags {
            manage_root: args.manage_root,
            policy: AttrPolicy {
                owner: !args.no_owner,
                xattrs: args.xattrs,
            },
        };
        let stdout = false;
        RunArgs::from_common(args.target, args.desired, args.common, stdout, flags)
    }
}

/// The clap command tree, for tooling that renders it (the `xtask` man pages).
pub fn command() -> clap::Command {
    Cli::command()
}

/// Parse the command line, run the chosen subcommand, and return its exit code.
pub fn main() -> process::ExitCode {
    let cli = Cli::parse();
    // The subcommand picks the format; dispatch statically -- the node type carries
    // the format's leaf type, so each format is its own monomorphization of `run`.
    let result = match cli.command {
        Command::Json(a) => ByteBackend::<Json>::run(&RunArgs::json(a)),
        Command::Yaml(a) => ByteBackend::<Yaml>::run(&RunArgs::byte(a, ())),
        Command::Toml(a) => ByteBackend::<Toml>::run(&RunArgs::byte(a, ())),
        Command::Plist(a) => ByteBackend::<Plist>::run(&RunArgs::plist(a)),
        Command::Xml(a) => ByteBackend::<Xml>::run(&RunArgs::xml(a)),
        Command::Directory(a) => Directory::run(&RunArgs::dir(a)),
    };
    match result {
        Ok(outcome) => outcome.into(),
        Err(e) => {
            // Not `eprintln!`, which panics (exit 101) on a closed stderr.
            let _ = writeln!(std::io::stderr(), "config-graft: {e}");
            process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::command;

    /// `command()` is what the xtask renders, one man page per subcommand.
    #[test]
    fn command_exposes_one_subcommand_per_format() {
        let cmd = command();
        cmd.clone().debug_assert();
        let names: Vec<&str> = cmd.get_subcommands().map(clap::Command::get_name).collect();
        assert_eq!(names, ["json", "yaml", "toml", "plist", "xml", "directory"]);
    }

    /// Each byte subcommand's help names only its own format, and its `--merge-key` and
    /// `--keep` help name and use the separator its paths take, on `-h`, `--help` and the
    /// man page alike: no `long_help` stands in front of it.
    #[test]
    fn byte_subcommand_help_speaks_of_its_own_format() {
        use super::FormatKind;
        let mut cmd = command();
        cmd.build();
        let formats = [
            FormatKind::Json,
            FormatKind::Yaml,
            FormatKind::Toml,
            FormatKind::Plist,
            FormatKind::Xml,
        ];
        let byte_subcommands: Vec<&str> = cmd
            .get_subcommands()
            .map(clap::Command::get_name)
            .filter(|name| !["directory", "help"].contains(name))
            .collect();
        assert_eq!(byte_subcommands, ["json", "yaml", "toml", "plist", "xml"]);
        for (name, format) in byte_subcommands.into_iter().zip(formats) {
            assert_eq!(format.subcommand(), name);
            let sub = cmd.find_subcommand(name).unwrap();
            let help = |id: &str| {
                let arg = sub.get_arguments().find(|arg| arg.get_id() == id).unwrap();
                assert!(arg.get_long_help().is_none(), "{name} {id}");
                arg.get_help()
                    .unwrap_or_else(|| panic!("{name} {id} has help"))
                    .to_string()
            };
            let desired = help("desired");
            for other in formats {
                assert_eq!(
                    desired.contains(other.root_mapping()),
                    other.name() == format.name(),
                    "{name}: {desired}"
                );
            }
            let (sep, joined_by) = match name {
                "plist" => (":", "a colon"),
                "xml" => ("/", "a slash"),
                _ => (".", "a dot"),
            };
            let merge_key = help("merge_key");
            let example = format!("spec{sep}containers=name");
            assert!(merge_key.contains(&example), "{name}");
            let joined = format!("segments joined by {joined_by},");
            assert!(merge_key.contains(&joined), "{name}: {merge_key}");
            let nested = format!("(metadata{sep}name)");
            assert!(merge_key.contains(&nested), "{name}: {merge_key}");
            assert_eq!(
                merge_key.contains("is a list of records"),
                name == "xml",
                "{name}"
            );
            let keep = help("keep");
            for help in [&merge_key, &keep] {
                assert_eq!(help.contains("double quotes"), name != "xml", "{help}");
            }
            for expected in [
                format!("ui{sep}font"),
                format!("keys joined by {joined_by} "),
            ] {
                assert!(keep.contains(&expected), "{name}: {keep}");
            }
        }
    }
}
