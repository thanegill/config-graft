//! Serialization formats at the I/O boundary. Each format reads its native
//! representation into a [`Node`] and writes a [`Node`] back out; the reconcile
//! engine in between is format-agnostic.
//!
//! Reconciliation is homogeneous -- one format governs TARGET, DESIRED, BASE, and
//! the output -- so there is never a cross-format conversion. Each format lives in
//! its own module ([`json`], [`plist`], [`yaml`], [`toml`], [`xml`]), with its own
//! `decode`/`encode` between its native value type and `Node`; this module holds
//! the shared [`Format`] trait and [`FormatKind`], where each format's name,
//! mapping words and path separator are registered. The [`directory`] module is the
//! odd one out: the `directory` subcommand reconciles a whole tree, which has no
//! single byte stream, so it does **not** implement the byte-oriented [`Format`]
//! trait -- it provides its own tree reader/writer and plugs into the shared run
//! driver via its own `Backend` impl (`Directory::run`).

use std::fmt;
use std::path::Path;
use std::str::FromStr;

use crate::error::{Error, Refusal, Role};
pub(crate) use crate::reconcile::collapse::{Normalized, Rewrites};
use crate::reconcile::{MergeKeys, Options, Pairing};
use crate::render::escape_debug;
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Step, Warning};

pub(crate) mod directory;
pub(crate) mod json;
pub(crate) mod plist;
pub(crate) mod toml;
mod toml_edit_apply;
pub(crate) mod xml;
mod xml_edit;
pub(crate) mod yaml;
mod yaml_edit;
mod yaml_match;
mod yaml_spell;
mod yaml_tree;

pub use json::Json;
pub use plist::Plist;
pub use toml::Toml;
pub use xml::Xml;
pub use yaml::Yaml;

/// Which file format a run uses, and the one place each format's identity is
/// written down: its name, the words for its root mapping and the separator its
/// key paths are joined with, all in `FormatKind::info`. The behavior lives in
/// [`Format`], whose `KIND` names the variant. A new format adds a variant and
/// its arm there, and no code matches on the format to re-derive its identity.
#[derive(Clone, Copy, Debug)]
pub enum FormatKind {
    Json,
    Plist,
    Yaml,
    Toml,
    Xml,
}

/// A format's identity, as [`FormatKind::info`] records it.
struct FormatInfo {
    name: &'static str,
    subcommand: &'static str,
    mapping_name: &'static str,
    root_mapping: &'static str,
    path_sep: &'static str,
    path_sep_words: &'static str,
    /// Whether a key can hold what a key path quotes one for.
    quotes_keys: bool,
    merge_key_note: &'static str,
    /// How deep a document may nest, in the units the format's syntax nests by.
    depth: (usize, &'static str),
}

/// Where a pass reads TARGET and DESIRED, for a refusal that names them.
pub(crate) struct InputPaths<'p> {
    pub(crate) target: &'p Path,
    pub(crate) desired: &'p Path,
}

/// How many containers a document may nest. The bound is the engine's, not any
/// one codec's -- `deep_merge`, `Display`, `--diff` and `encode` all recurse over
/// [`Node`] -- so a codec whose parser caps nothing enforces this one instead, and
/// refuses a deeper document rather than letting the walk abort the process. An
/// order of magnitude below where a run actually runs out of stack (measured in
/// issue #48).
pub(crate) const MAX_DEPTH: usize = 512;

/// How many containers a plist may nest: the `plist` crate's own limit, which its
/// reader enforces before it builds anything deeper.
pub(crate) const PLIST_MAX_DEPTH: usize = 128;

/// How much a document may grow by the copies its parser makes of the values it
/// shares (a YAML anchor and its aliases, a binary plist object referenced
/// again), in estimated bytes. A copied container costs [`EXPANDED_VALUE_COST`]
/// for each value in it, itself included, plus their string or data payloads:
/// about a million values copied. A re-used scalar costs only its payload,
/// because copying scalars grows memory only in proportion to the file, and
/// growing it exponentially takes a shared container. A format whose parser
/// copies shared values bounds this before parsing, so a few hundred bytes of
/// nested aliases cannot expand until memory runs out. A value that is not
/// shared is not copied and does not count, so a file that shares nothing takes
/// memory in proportion to its size and is never refused for it.
pub(crate) const MAX_EXPANDED_BYTES: u64 = 256 << 20;

/// What each value in a copied container costs toward [`MAX_EXPANDED_BYTES`]
/// besides its payload.
pub(crate) const EXPANDED_VALUE_COST: u64 = 256;

impl FormatKind {
    /// Each format's identity: the table every accessor below reads.
    const fn info(self) -> FormatInfo {
        match self {
            FormatKind::Json => FormatInfo {
                name: "JSON",
                subcommand: "json",
                mapping_name: "an object",
                root_mapping: "a JSON object",
                path_sep: ".",
                path_sep_words: "a dot",
                quotes_keys: true,
                merge_key_note: "",
                depth: (MAX_DEPTH, "levels"),
            },
            FormatKind::Plist => FormatInfo {
                name: "plist",
                subcommand: "plist",
                mapping_name: "a dictionary",
                root_mapping: "a plist dictionary",
                path_sep: ":",
                path_sep_words: "a colon",
                quotes_keys: true,
                merge_key_note: "",
                depth: (PLIST_MAX_DEPTH, "levels"),
            },
            FormatKind::Yaml => FormatInfo {
                name: "YAML",
                subcommand: "yaml",
                mapping_name: "a mapping",
                root_mapping: "a YAML mapping",
                path_sep: ".",
                path_sep_words: "a dot",
                quotes_keys: true,
                merge_key_note: "",
                depth: (MAX_DEPTH, "levels"),
            },
            FormatKind::Toml => FormatInfo {
                name: "TOML",
                subcommand: "toml",
                mapping_name: "a table",
                root_mapping: "a TOML table",
                path_sep: ".",
                path_sep_words: "a dot",
                quotes_keys: true,
                merge_key_note: "",
                depth: (MAX_DEPTH, "levels"),
            },
            FormatKind::Xml => FormatInfo {
                name: "XML",
                subcommand: "xml",
                mapping_name: "an element",
                root_mapping: "an XML element",
                path_sep: "/",
                path_sep_words: "a slash",
                quotes_keys: false,
                merge_key_note: " Below the root, a name whose every element carries FIELD \
                     (only at PATH, for PATH=FIELD) is a list of records in all three \
                     inputs, even where each holds one, but for one on the way to a \
                     nested FIELD that keys a list.",
                depth: (MAX_DEPTH / 2, "elements"),
            },
        }
    }

    /// The format's name, for diagnostics.
    pub const fn name(self) -> &'static str {
        self.info().name
    }

    /// The format's subcommand, which `--decode` and `--encode` are told as
    /// `CONFIG_GRAFT_FORMAT`.
    pub const fn subcommand(self) -> &'static str {
        self.info().subcommand
    }

    /// What this format calls its root mapping, for diagnostics.
    pub const fn mapping_name(self) -> &'static str {
        self.info().mapping_name
    }

    /// This format's root mapping named with the format, for diagnostics: "a JSON
    /// object".
    pub const fn root_mapping(self) -> &'static str {
        self.info().root_mapping
    }

    /// Separator between key-path segments in user-facing diagnostics (`--diff`,
    /// conflict warnings, refusals) and in a `--merge-key` scope.
    pub const fn path_sep(self) -> &'static str {
        self.info().path_sep
    }

    /// [`FormatKind::path_sep`] in words, for help text: "a dot".
    pub const fn path_sep_words(self) -> &'static str {
        self.info().path_sep_words
    }

    /// How deep a document may nest, and in what: an XML element counts as
    /// two of [`MAX_DEPTH`]'s levels, since it may sit in a list.
    pub const fn depth(self) -> (usize, &'static str) {
        self.info().depth
    }

    /// Whether a key of this format can hold the usual reasons a key path quotes one:
    /// the separator, a space, a quote. An XML name can hold none of them, only the
    /// odd invisible character (a zero-width joiner), so its help leaves quoting out.
    pub const fn quotes_keys(self) -> bool {
        self.info().quotes_keys
    }

    /// What only this format's `--merge-key` does, for its help, if anything:
    /// a sentence with a leading space, or nothing.
    pub const fn merge_key_note(self) -> &'static str {
        self.info().merge_key_note
    }
}

/// A format's I/O boundary: parse bytes into a `Node` of this format's leaf type
/// and serialize one back to text. Not object-safe (the node type varies per
/// format), so dispatch is static: `main` calls `ByteBackend::<F>::run` per format.
pub trait Format {
    /// This format's own leaf type, so a JSON node can't hold a plist `Date` and
    /// each format's `Node` -> native encoder is total.
    type Leaf: Leaf;
    /// The `FormatKind` this format corresponds to, whose methods give its name,
    /// mapping words and key-path separator.
    const KIND: FormatKind;
    /// The flags only this format's subcommand has, the part of the byte backend's
    /// flags [`Format::session`] and [`Format::unify`] read: JSON's [`Indent`],
    /// plist's [`PlistFormat`], XML's `--list` paths, nothing for YAML and TOML.
    type Flags;
    /// What a pass settles once from TARGET's bytes and the flags, before any input
    /// is parsed, for the hooks that shape the write to read: JSON's [`Indent`],
    /// plist's [`PlistSession`](plist::PlistSession), nothing for YAML, TOML and
    /// XML.
    type Session;
    /// Parse `bytes`, or say why they don't parse as this format.
    fn parse(bytes: &[u8]) -> Result<Node<Self::Leaf>, ParseFailure>;
    /// This pass's session, from `current`, the bytes TARGET is parsed from (empty
    /// when it is absent), and the subcommand's `flags`.
    ///
    /// Called once per pass, before any input is parsed: plist's date floor runs at
    /// read time and depends on the encoding, so settling it later would normalize
    /// against an encoding the write does not use. A plist session holds what it
    /// made of `current` too, so the encoding `follow` writes and what may carry
    /// over into it are one judgement of the bytes, never two.
    fn session(current: &[u8], flags: &Self::Flags) -> Self::Session;
    /// Whether this pass's write, over a TARGET that holds something, would move it
    /// from one of the format's encodings to another: a change even when the value
    /// is not. Only plist has two; `follow` keeps the file's, so only
    /// `--plist-format` naming the other asks for this. A file in neither (an
    /// OpenStep plist) has no encoding to change.
    fn reencodes(_session: &Self::Session) -> bool {
        false
    }
    /// Refuse a write whose output encoding cannot carry what the run *introduces*.
    /// A value `target` already holds is passed through, or refusing it would fail
    /// every run against a file the app itself wrote; it counts as already there
    /// only in the encoding being written, which `session` knows. `emits` is whether
    /// the run puts `result` out as new bytes at all, to TARGET or to stdout; a run
    /// that does neither leaves every value as the file has it.
    fn refuse_on_write(
        _result: &Node<Self::Leaf>,
        _target: &Node<Self::Leaf>,
        _session: &Self::Session,
        _emits: bool,
    ) -> Result<Vec<Warning<Self::Leaf>>, Error> {
        Ok(Vec::new())
    }
    /// Reduce a freshly parsed node to the precision this run's output encoding
    /// can actually hold. Applied to **every** input (TARGET, DESIRED, BASE), so
    /// the prune comparison, `--diff` and the change check all see the values that
    /// will land on disk rather than three different precisions. `None` means
    /// nothing needed changing, so the caller keeps the node it already has.
    fn normalize_for_run(
        _node: &Node<Self::Leaf>,
        _session: &Self::Session,
    ) -> Result<Option<Normalization<Self::Leaf>>, Error> {
        Ok(None)
    }
    /// Settle, across TARGET, DESIRED and BASE, a shape the format's syntax leaves
    /// open in any one document, and return what it has to warn about. Runs once a
    /// pass, after [`Format::normalize_for_run`] and before the reconcile, with the
    /// parsed `--merge-key` specs, the subcommand's `flags`, and where TARGET and
    /// DESIRED were read, for a refusal that names them. A format that
    /// unifies must not also normalize: `--diff` and change detection compare the
    /// result with TARGET as read, which would then be in its own shape. Default:
    /// every input's shape is its own.
    fn unify(
        _merge_keys: &MergeKeys,
        _flags: &Self::Flags,
        _paths: &InputPaths<'_>,
        _target: &mut Node<Self::Leaf>,
        _desired: &mut Node<Self::Leaf>,
        _base: Option<&mut Node<Self::Leaf>>,
    ) -> Result<Vec<Warning<Self::Leaf>>, Error> {
        Ok(Vec::new())
    }
    /// Settle in the reconciled `result`, against `target` and `desired` as the
    /// reconcile saw them, what only the format can (what its writer adds to any
    /// document, or a combination its syntax cannot hold), so `--diff` and change
    /// detection compare it with TARGET as it would land, returning a warning for
    /// what it removed that the user should hear of. Pairs a node with the inputs'
    /// only through [`for_each_merged`](crate::reconcile::merged::for_each_merged),
    /// which takes the records as `pairing` says the engine paired them. Runs once a
    /// pass, after the reconcile. Default: the result as the reconcile gave it.
    fn settle_result(
        _options: &Options,
        _target: &Node<Self::Leaf>,
        _desired: &Node<Self::Leaf>,
        _pairing: &Pairing,
        _result: &mut Node<Self::Leaf>,
    ) -> Vec<Warning<Self::Leaf>> {
        Vec::new()
    }
    /// Serialize `result` to bytes, so plist can write binary. `current` is the
    /// target's existing on-disk bytes and `target` what they parsed to: YAML,
    /// TOML and XML edit them in place through [`write_in_place`] to keep
    /// comments, JSON keeps their byte-order mark, and plist ignores them. `pairing`
    /// says which record of `target` the reconcile made each one of `result` from, for
    /// an editor that has to tell what a changed one was.
    fn serialize(
        result: &Node<Self::Leaf>,
        target: &Node<Self::Leaf>,
        current: &[u8],
        session: &Self::Session,
        pairing: &Pairing,
    ) -> Result<Vec<u8>, Error>;
}

/// A normalized copy of one input, produced only when there was something to
/// change -- the caller keeps the original otherwise, so a format that normalizes
/// nothing costs no allocation and the default folds away.
pub struct Normalization<L: Leaf> {
    pub node: Node<L>,
    pub rewritten: Rewrites,
}

/// Which encoding a plist run writes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, clap::ValueEnum)]
pub enum PlistFormat {
    /// Keep the encoding the target already has (default), XML when there is no
    /// target to follow.
    #[default]
    Follow,
    /// Always write XML.
    Xml,
    /// Always write binary.
    Binary,
}

/// Output indentation for the JSON writer: a number of spaces, or a tab.
#[derive(Clone, Copy, Debug)]
pub enum Indent {
    Spaces(u8),
    Tab,
}

/// Two spaces, what `--indent` defaults to.
impl Default for Indent {
    fn default() -> Indent {
        Indent::Spaces(2)
    }
}

/// How `--help` shows an indent: the spelling `FromStr` accepts.
impl fmt::Display for Indent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Indent::Spaces(n) => write!(f, "{n}"),
            Indent::Tab => f.write_str("tab"),
        }
    }
}

/// A `--indent` value: a non-negative number of spaces, or `tab`. clap parses the
/// flag through this, so an invalid value is a usage error (exit 2).
impl FromStr for Indent {
    type Err = String;

    fn from_str(spec: &str) -> Result<Self, Self::Err> {
        if spec == "tab" {
            return Ok(Indent::Tab);
        }
        let spaces: usize = spec
            .parse()
            .map_err(|_| format!("expected a number or 'tab', got {spec:?}"))?;
        // The JSON writer takes a `u8`, and silently emitting a different shape
        // than the one asked for is worse than refusing the width.
        let max = u8::MAX;
        u8::try_from(spaces)
            .map(Indent::Spaces)
            .map_err(|_| format!("indent must be at most {max}, got {spaces}"))
    }
}

/// Why a file's bytes did not become a [`Node`], for the refusal to say.
#[derive(Debug)]
pub enum ParseFailure {
    /// Not well-formed: the parser's own message, led by the line and column
    /// where the parser gives a position. Built through [`ParseFailure::syntax`]
    /// and its siblings, which escape control and invisible formatting chars.
    Syntax(String),
    /// Nested deeper than [`FormatKind::depth`] allows.
    TooDeep,
    /// Would grow past [`MAX_EXPANDED_BYTES`] once its shared values are copied out.
    TooLarge,
    /// Well-formed, but holding something config-graft cannot reconcile, named
    /// as a noun phrase ("a tagged value").
    Unsupported(&'static str),
    /// A YAML integer, at `path`, outside the `i64` range `YamlLeaf` holds integers in.
    IntegerOutOfRange { path: DiagnosticPath },
}

impl ParseFailure {
    /// `self`, met one step below the node it is now reported for: a failure
    /// that names where it was found gains that step in front of its path.
    fn within(self, step: impl FnOnce() -> Step) -> Self {
        match self {
            ParseFailure::IntegerOutOfRange { mut path } => {
                path.prepend(step());
                ParseFailure::IntegerOutOfRange { path }
            }
            other => other,
        }
    }

    /// A syntax error with no position.
    fn syntax(message: impl fmt::Display) -> Self {
        ParseFailure::Syntax(printable(&message.to_string()))
    }

    /// A syntax error `message` at 1-based `line` and `column`.
    fn syntax_at_line(line: usize, column: usize, message: impl fmt::Display) -> Self {
        let message = printable(&message.to_string());
        if message.is_empty() {
            ParseFailure::Syntax(format!("line {line}, column {column}"))
        } else {
            ParseFailure::Syntax(format!("line {line}, column {column}: {message}"))
        }
    }

    /// A syntax error `message` at byte `offset` of `text`, counted in chars
    /// from the start of its line. An offset past the end or inside a char is
    /// moved back to the nearest char boundary.
    fn syntax_at(text: &str, offset: usize, message: impl fmt::Display) -> Self {
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let before = &text[..offset];
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        let line = before.matches('\n').count() + 1;
        let column = before[line_start..].chars().count() + 1;
        Self::syntax_at_line(line, column, message)
    }

    /// `bytes` are not UTF-8: the position where their valid prefix ends.
    fn not_utf8(bytes: &[u8], error: std::str::Utf8Error) -> Self {
        let valid = std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or_default();
        Self::syntax_at(valid, valid.len(), "not UTF-8")
    }
}

/// `message` on one line with nothing in it that could write to the terminal
/// through a refusal. A single quote, which XML's messages quote names in, is
/// left as it is: it writes nothing.
fn printable(message: &str) -> String {
    message
        .trim()
        .split('\'')
        .map(escape_debug)
        .collect::<Vec<_>>()
        .join("'")
}

/// How a [`write_in_place`] came by its text, which words a read-back refusal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Written {
    /// TARGET held nothing, so the result was written canonically.
    Canonically,
    /// TARGET's text was edited in place.
    InPlace,
}

/// A format whose writer edits TARGET's text in place, so its comments and layout
/// survive (YAML, TOML, XML). [`write_in_place`] is the one frame they share: each such
/// format implements these three and routes its [`Format::serialize`] to it.
trait EditsInPlace: Format {
    /// `result` written canonically, for a TARGET that holds nothing, or why the
    /// format cannot write it.
    fn write_canonical(result: &Node<Self::Leaf>) -> Result<String, Refusal>;
    /// `body`, TARGET's text without a byte-order mark, edited so it reads as
    /// `result`. `target` is what TARGET's whole bytes parsed to; the editor takes
    /// it rather than re-deriving it from `body`, though it may still parse `body`
    /// for spans or for a document it can edit. `pairing` is as for
    /// [`Format::serialize`].
    fn edit(
        body: &str,
        target: &Node<Self::Leaf>,
        result: &Node<Self::Leaf>,
        pairing: &Pairing,
    ) -> Result<String, Error>;
    /// Whether `text`, written `how`, reads back as exactly `result`: the backstop
    /// between the writer and the disk, refused in the words of how it was written.
    fn reads_back(text: &str, result: &Node<Self::Leaf>, how: Written) -> Result<(), Refusal>;
}

/// The `serialize` of every [`EditsInPlace`] format: a TARGET that holds something
/// is edited in place so its comments survive; an empty or whitespace-only one (a
/// first apply) is written canonically, and so is one that is not UTF-8. Either way
/// the format's `reads_back` judges the text before it is written. A leading
/// byte-order mark is kept out of the canonical write and the edit, and written
/// back in front of the result: the YAML parser reads it as part of the first
/// key, and the TOML editor drops it.
///
/// A TARGET that holds something and already reads as the result is returned as
/// it stands, without asking the editor, so a run that changes nothing is never
/// refused for a file the editor could not change.
fn write_in_place<F: EditsInPlace>(
    current: &[u8],
    target: &Node<F::Leaf>,
    result: &Node<F::Leaf>,
    pairing: &Pairing,
) -> Result<Vec<u8>, Error> {
    let current = std::str::from_utf8(current).unwrap_or("");
    let (bom, body) = match current.strip_prefix(BYTE_ORDER_MARK) {
        Some(body) => (BYTE_ORDER_MARK, body),
        None => ("", current),
    };
    let blank = is_blank(body.as_bytes());
    if !blank && target == result {
        return Ok(current.as_bytes().to_vec());
    }
    let unsafe_edit = |refusal| Error::UnsafeEdit {
        kind: F::KIND,
        refusal,
    };
    let (text, how) = if blank {
        let text = F::write_canonical(result).map_err(unsafe_edit)?;
        (text, Written::Canonically)
    } else {
        (F::edit(body, target, result, pairing)?, Written::InPlace)
    };
    F::reads_back(&text, result, how).map_err(unsafe_edit)?;
    Ok(format!("{bom}{text}").into_bytes())
}

/// U+FEFF, which a UTF-8 file may open with.
const BYTE_ORDER_MARK: &str = "\u{feff}";

/// Whether most of `text`'s lines end in CRLF: the line ending the in-place
/// editors give the lines they write.
fn mostly_crlf(text: &str) -> bool {
    text.matches("\r\n").count() * 2 > text.matches('\n').count()
}

/// Read and parse `path`, the run's input in `role`, with format `F`. `Ok(None)`
/// means the file is not there (or is empty, which is how a caller stages a first
/// apply); an `Err` means it is there and could not be understood, or its root is
/// not `F`'s mapping. Keeping those apart matters: the run treats an absent TARGET
/// as `{}`, right for a first apply and destructive for a file that failed to parse.
pub fn read_file<F: Format>(role: Role, path: &Path) -> Result<Option<Node<F::Leaf>>, Error> {
    let bytes = read_bytes(path).map_err(|source| Error::read(path, source))?;
    parse_file::<F>(role, path, bytes.as_deref())
}

/// Whether `bytes` are only whitespace, as in a file staged for a first apply, after a
/// byte-order mark or not.
///
/// Whitespace is space, tab, line feed and carriage return: what JSON and XML
/// call whitespace, and YAML's white space and line breaks. A form feed is none of
/// these formats' whitespace (nor TOML's), so a file holding one holds something,
/// and `u8::is_ascii_whitespace`, which counts it, would let a run write DESIRED
/// over it as a first apply.
pub fn is_blank(bytes: &[u8]) -> bool {
    bytes
        .strip_prefix(BYTE_ORDER_MARK.as_bytes())
        .unwrap_or(bytes)
        .iter()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
}

/// The bytes at `path`, or `None` when there is no file there.
pub fn read_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// [`read_file`] over bytes already read from `path`: `None` is a missing file.
pub fn parse_file<F: Format>(
    role: Role,
    path: &Path,
    bytes: Option<&[u8]>,
) -> Result<Option<Node<F::Leaf>>, Error> {
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    match F::parse(bytes) {
        Ok(node) if node.is_map() => Ok(Some(node)),
        Ok(_) => Err(Error::NotMapping {
            role,
            path: path.to_path_buf(),
            kind: F::KIND,
        }),
        // Checked only after parsing fails, so a format whose empty document is
        // meaningful (TOML's empty table) still parses it.
        Err(_) if is_blank(bytes) => Ok(None),
        Err(failure) => Err(Error::Unreadable {
            role,
            path: path.to_path_buf(),
            kind: F::KIND,
            failure,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail(failure: ParseFailure) -> String {
        match failure {
            ParseFailure::Syntax(detail) => detail,
            other => panic!("expected a syntax failure, got {other:?}"),
        }
    }

    #[test]
    fn syntax_at_counts_lines_and_chars() {
        let at = |text: &str, offset| detail(ParseFailure::syntax_at(text, offset, "m"));
        assert_eq!(at("abc", 0), "line 1, column 1: m");
        assert_eq!(at("ééx", "éé".len()), "line 1, column 3: m");
        assert_eq!(at("a\r\nbc", 4), "line 2, column 2: m");
        assert_eq!(at("a\nb", 2), "line 2, column 1: m");
        assert_eq!(at("ab\n", 3), "line 2, column 1: m");
        assert_eq!(at("é", 1), "line 1, column 1: m");
        assert_eq!(at("ab", 99), "line 1, column 3: m");
    }

    #[test]
    fn a_syntax_message_is_one_printable_line() {
        let at = |message: &str| detail(ParseFailure::syntax_at("", 0, message));
        assert_eq!(at(""), "line 1, column 1");
        assert_eq!(at("first\nsecond\n"), "line 1, column 1: first\\nsecond");
        assert_eq!(at("a\u{202e}b"), "line 1, column 1: a\\u{202e}b");
        assert_eq!(
            at("\u{ad}\u{61c}\u{180e}\u{200b}\u{2028}\u{206f}\u{fff9}\u{fffb}\u{e0001}\u{e0020}\u{e007f}"),
            "line 1, column 1: \\u{ad}\\u{61c}\\u{180e}\\u{200b}\\u{2028}\\u{206f}\\u{fff9}\\u{fffb}\\u{e0001}\\u{e0020}\\u{e007f}"
        );
        assert_eq!(
            at("\u{2027}\u{e0080}"),
            "line 1, column 1: \u{2027}\\u{e0080}"
        );
        assert_eq!(at("key \u{1b}[31m"), "line 1, column 1: key \\u{1b}[31m");
        assert_eq!(at("\u{feff}"), "line 1, column 1: \\u{feff}");
    }

    #[test]
    fn not_utf8_points_at_the_first_bad_byte() {
        let bytes = [b"ok\n".as_slice(), &[0xc3, b'(']].concat();
        let error = std::str::from_utf8(&bytes).unwrap_err();
        assert_eq!(
            detail(ParseFailure::not_utf8(&bytes, error)),
            "line 2, column 1: not UTF-8"
        );
    }
}
