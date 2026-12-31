//! YAML codec, leaf type, and I/O (via `saphyr`, YAML 1.2). Existing targets are
//! edited in place to preserve comments (see [`super::yaml_edit`]); empty/
//! first-apply targets are emitted canonically here.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;

use indexmap::IndexMap;
use saphyr_parser::{Event, Parser, ScalarStyle, ScanError, Span, SpannedEventReceiver};

use super::yaml_spell::{Form, Origin};
use super::yaml_tree::YamlStr;
use super::{
    is_blank, write_in_place, EditsInPlace, Format, FormatKind, ParseFailure, Written,
    EXPANDED_VALUE_COST, MAX_DEPTH, MAX_EXPANDED_BYTES,
};
use crate::error::{Error, Refusal};
use crate::reconcile::Pairing;
use crate::render::{quote, render_f64};
use crate::value::{CanonicalF64, Leaf, Node};
use crate::warning::{DiagnosticPath, Step};

/// YAML codec.
pub struct Yaml;

/// The most characters YAML 1.2 allows an implicit key in a block mapping, the
/// space before its `:` included; a longer key must be written explicitly, as
/// `? key`. PyYAML and libyaml hold a flow mapping's keys to it too.
pub(super) const MAX_IMPLICIT_KEY_CHARS: usize = 1024;

/// What a mapping key is, as the reader resolves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyKind {
    String,
    Int,
    Float,
    Bool,
}

impl KeyKind {
    /// The kind of a non-null key `scalar`.
    pub(super) fn of(scalar: &saphyr::Scalar) -> Self {
        match scalar {
            saphyr::Scalar::Integer(_) => KeyKind::Int,
            saphyr::Scalar::FloatingPoint(_) => KeyKind::Float,
            saphyr::Scalar::Boolean(_) => KeyKind::Bool,
            saphyr::Scalar::String(_) | saphyr::Scalar::Null => KeyKind::String,
        }
    }
}

/// What a marker for a long key opens and closes with in [`Yaml::emit`].
const LONG_KEY_MARK: char = '\u{1}';

/// A YAML leaf value. saphyr resolves integers to `i64`, so there is no unsigned
/// variant, and YAML has none of plist's exotic scalars.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum YamlLeaf {
    Null,
    Bool(bool),
    Int(i64),
    Float(CanonicalF64),
    String(String),
}

impl fmt::Display for YamlLeaf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            YamlLeaf::Null => f.write_str("null"),
            YamlLeaf::Bool(b) => write!(f, "{b}"),
            YamlLeaf::Int(i) => write!(f, "{i}"),
            YamlLeaf::Float(v) => f.write_str(&yaml_float(v.0)),
            YamlLeaf::String(s) => f.write_str(&quote(s)),
        }
    }
}

impl Leaf for YamlLeaf {}

impl Yaml {
    /// Refuses what `Node` cannot hold, such as a null or collection key, a
    /// tag, an alias or an integer outside `i64`. A key that is an integer,
    /// float or bool becomes a string (see [`key_string`]).
    ///
    /// Scalars arrive unresolved (`Representation`), so an integer literal can
    /// be told apart from a float: saphyr would resolve one past `i64` to the
    /// nearest float, or a hex or octal one to a string, and the value it stood
    /// for would be lost.
    fn decode(value: &saphyr::Yaml<'_>) -> Result<Node<YamlLeaf>, ParseFailure> {
        if integer_outside_i64(value).is_some() {
            return Err(ParseFailure::IntegerOutOfRange {
                path: DiagnosticPath::new(),
            });
        }
        match value {
            saphyr::Yaml::Mapping(m) => {
                // Keys are resolved before any value is decoded, so a string
                // key written twice in two spellings (`a`, `"a"`) keeps only
                // its last entry, in that entry's place, as when saphyr
                // resolves keys while loading: the entry it overrides is never
                // read. A key that reads as the same string as another, where
                // either is not a string (`200`, `"200"`; `0x10`, `16`), is
                // refused: they are different keys, or one written two ways, to
                // every other reader. So are two numbers of one value (`1`,
                // `1.0`; `0.0`, `-0.0`), which other readers take for one key.
                let mut entries: IndexMap<String, LastEntry> = IndexMap::with_capacity(m.len());
                let mut numbers = HashSet::new();
                for (at, (k, value)) in m.iter().enumerate() {
                    if let Some(literal) = integer_outside_i64(k) {
                        let failure = ParseFailure::IntegerOutOfRange {
                            path: DiagnosticPath::new(),
                        };
                        return Err(failure.within(|| Step::Key(literal.to_string())));
                    }
                    let (key, is_string) = match &*resolved(k) {
                        saphyr::Yaml::Value(scalar) => {
                            if let Some(number) = numeric_identity(scalar) {
                                if !numbers.insert(number) {
                                    return Err(ParseFailure::Unsupported(TWICE));
                                }
                                let read_otherwise_in_yaml_1_1 = matches!(
                                    k,
                                    saphyr::Yaml::Representation(text, saphyr::ScalarStyle::Plain, tag)
                                        if tag.as_ref().is_none_or(|tag| tag.suffix == "int")
                                            && !reads_alike_in_yaml_1_1(text)
                                );
                                if read_otherwise_in_yaml_1_1 {
                                    return Err(ParseFailure::Unsupported(
                                        "a number key YAML 1.1 reads as another key",
                                    ));
                                }
                            }
                            (
                                key_string(scalar).map_err(ParseFailure::Unsupported)?,
                                matches!(scalar, saphyr::Scalar::String(_)),
                            )
                        }
                        saphyr::Yaml::Mapping(_) | saphyr::Yaml::Sequence(_) => {
                            return Err(ParseFailure::Unsupported(
                                "a mapping key that is a mapping or sequence",
                            ))
                        }
                        _ => return Err(ParseFailure::Unsupported("a tagged mapping key")),
                    };
                    let entry = LastEntry {
                        at,
                        value,
                        is_string,
                    };
                    let overridden = entries.insert(key, entry);
                    if overridden.is_some_and(|entry| !(entry.is_string && is_string)) {
                        return Err(ParseFailure::Unsupported(TWICE));
                    }
                }
                entries.sort_unstable_by(|_, one, _, other| one.at.cmp(&other.at));
                let mut map = IndexMap::with_capacity(entries.len());
                for (key, entry) in entries {
                    let decoded = Yaml::decode(entry.value)
                        .map_err(|failure| failure.within(|| Step::Key(key.clone())))?;
                    map.insert(key, decoded);
                }
                Ok(Node::Map(map))
            }
            saphyr::Yaml::Sequence(a) => {
                let mut out = Vec::with_capacity(a.len());
                for (index, e) in a.iter().enumerate() {
                    out.push(
                        Yaml::decode(e).map_err(|failure| failure.within(|| Step::Index(index)))?,
                    );
                }
                Ok(Node::Array(out))
            }
            saphyr::Yaml::Representation(..) => Yaml::decode(&resolved(value)),
            saphyr::Yaml::Value(scalar) => Ok(Node::Leaf(match scalar {
                saphyr::Scalar::Null => YamlLeaf::Null,
                saphyr::Scalar::Boolean(b) => YamlLeaf::Bool(*b),
                saphyr::Scalar::Integer(i) => YamlLeaf::Int(*i),
                saphyr::Scalar::FloatingPoint(f) => YamlLeaf::Float(CanonicalF64(f.into_inner())),
                saphyr::Scalar::String(s) => YamlLeaf::String(s.to_string()),
            })),
            saphyr::Yaml::Tagged(..) => Err(ParseFailure::Unsupported("a tagged value")),
            saphyr::Yaml::Alias(_) => Err(ParseFailure::Unsupported("an alias")),
            saphyr::Yaml::BadValue => Err(ParseFailure::Unsupported("an unresolved value")),
        }
    }

    /// `node` as saphyr's emitter writes it in block style, minus the document
    /// marker, except that a key whose text runs past
    /// [`MAX_IMPLICIT_KEY_CHARS`] is written as an explicit `? key`, with its
    /// `:` on the next line at the key's column. A block mapping allows no
    /// longer implicit key and saphyr's reader enforces that, but its emitter
    /// writes every scalar key implicitly, so such a write was refused.
    ///
    /// Each such key goes through the emitter as a marker written verbatim,
    /// `\u{1}` and its index and `\u{1}`, then is swapped in. A string holding
    /// U+0001 is always written escaped, so a marker can match only itself, and
    /// the markers come out in the order they were made.
    pub(super) fn emit(node: &Node<YamlLeaf>) -> String {
        Yaml::emit_from(node, None)
    }

    /// [`Yaml::emit`], with what `origin` says the target has written as the
    /// target writes it.
    pub(super) fn emit_from(node: &Node<YamlLeaf>, origin: Option<&Origin>) -> String {
        let mut long_keys = Vec::new();
        let encoded = Yaml::encode(node, origin, &mut long_keys);
        with_long_keys(emit_without_marker(&encoded), &long_keys)
    }

    /// [`Yaml::emit_from`] for a mapping whose one entry is `key: value`, with the
    /// key written plain as `spelled`, or as a string without one.
    pub(super) fn emit_entry(
        key: &str,
        spelled: Option<String>,
        value: &Node<YamlLeaf>,
        origin: Option<&Origin>,
    ) -> String {
        let mut long_keys = Vec::new();
        let mut entry = saphyr::Mapping::new();
        let key = encode_key(key, spelled, &mut long_keys);
        entry.insert(key, Yaml::encode(value, origin, &mut long_keys));
        with_long_keys(
            emit_without_marker(&saphyr::Yaml::Mapping(entry)),
            &long_keys,
        )
    }

    /// [`Yaml::emit_from`] for a sequence whose one element is `value`.
    pub(super) fn emit_item(value: &Node<YamlLeaf>, origin: &Origin) -> String {
        let mut long_keys = Vec::new();
        let item = Yaml::encode(value, Some(origin), &mut long_keys);
        with_long_keys(
            emit_without_marker(&saphyr::Yaml::Sequence(vec![item])),
            &long_keys,
        )
    }

    /// `node` as a saphyr tree, its keys written by [`encode_key`].
    fn encode(
        node: &Node<YamlLeaf>,
        origin: Option<&Origin>,
        long_keys: &mut Vec<String>,
    ) -> saphyr::Yaml<'static> {
        match node {
            Node::Map(map) => {
                let mut origins = origin.map(|origin| origin.entries(map, Form::Block).into_iter());
                let mut encoded = saphyr::Mapping::new();
                for (name, value) in map {
                    let (spelled, origin) = match origins.as_mut().and_then(Iterator::next) {
                        Some((spelled, origin)) => (spelled, Some(origin)),
                        None => (None, None),
                    };
                    let key = encode_key(name, spelled, long_keys);
                    encoded.insert(key, Yaml::encode(value, origin.as_ref(), long_keys));
                }
                saphyr::Yaml::Mapping(encoded)
            }
            Node::Array(items) => {
                let mut origins = origin.map(|origin| origin.items(items).into_iter());
                let encoded = items
                    .iter()
                    .map(|item| {
                        let origin = origins.as_mut().and_then(Iterator::next);
                        Yaml::encode(item, origin.as_ref(), long_keys)
                    })
                    .collect();
                saphyr::Yaml::Sequence(encoded)
            }
            Node::Leaf(leaf) => match origin.and_then(|origin| origin.scalar(leaf, Form::Block)) {
                Some(text) => plain(text.to_string()),
                None => leaf.into(),
            },
        }
    }
}

/// A scalar written as `text`, plain.
fn plain(text: String) -> saphyr::Yaml<'static> {
    saphyr::Yaml::Representation(Cow::Owned(text), ScalarStyle::Plain, None)
}

/// `key` as a saphyr node: plain as `spelled` where that is given, or else as a
/// string, or, when that is too long to be an implicit key, a marker for
/// [`with_long_keys`] to replace with its text, which is pushed onto `long_keys`.
fn encode_key(
    key: &str,
    spelled: Option<String>,
    long_keys: &mut Vec<String>,
) -> saphyr::Yaml<'static> {
    if let Some(text) = spelled {
        return plain(text);
    }
    let encoded = yaml_string(key.to_string());
    let text = emit_without_marker(&encoded);
    if text.chars().count() <= MAX_IMPLICIT_KEY_CHARS {
        return encoded;
    }
    let marker = format!("{LONG_KEY_MARK}{}{LONG_KEY_MARK}", long_keys.len());
    long_keys.push(text);
    plain(marker)
}

/// `text`, as saphyr emitted it, with the marker of each of `long_keys` replaced by
/// the key, written explicitly (see [`Yaml::emit`]).
fn with_long_keys(mut text: String, long_keys: &[String]) -> String {
    let mut search_from = 0;
    for (index, key) in long_keys.iter().enumerate() {
        let marker = format!("{LONG_KEY_MARK}{index}{LONG_KEY_MARK}:");
        let at = search_from
            + text[search_from..]
                .find(&marker)
                .expect("the emitter writes each marker");
        let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
        let column = text[line_start..at].chars().count();
        let explicit = format!("? {key}\n{}:", " ".repeat(column));
        text.replace_range(at..at + marker.len(), &explicit);
        search_from = at + explicit.len();
    }
    text
}

impl Format for Yaml {
    type Leaf = YamlLeaf;
    const KIND: FormatKind = FormatKind::Yaml;
    type Flags = ();
    type Session = ();

    fn parse(bytes: &[u8]) -> Result<Node<YamlLeaf>, ParseFailure> {
        let text =
            std::str::from_utf8(bytes).map_err(|error| ParseFailure::not_utf8(bytes, error))?;
        let text = text.strip_prefix(super::BYTE_ORDER_MARK).unwrap_or(text);
        let documents = BoundedText::try_from(text)?.load().map_err(|error| {
            let marker = error.marker();
            ParseFailure::syntax_at_line(marker.line(), marker.col() + 1, error.info())
        })?;
        match documents.as_slice() {
            [] if is_blank(bytes) => Err(ParseFailure::syntax("no document")),
            [] => Ok(Node::empty_map()),
            [saphyr::Yaml::Representation(root, ScalarStyle::Plain, None)]
                if root.is_empty() && !empty_root_has_a_place(text) =>
            {
                Ok(Node::empty_map())
            }
            [doc] => Yaml::decode(doc),
            _ => Err(ParseFailure::Unsupported("more than one document")),
        }
    }

    fn session(_current: &[u8], _flags: &()) {}

    fn serialize(
        result: &Node<YamlLeaf>,
        target: &Node<YamlLeaf>,
        current: &[u8],
        _session: &(),
        pairing: &Pairing,
    ) -> Result<Vec<u8>, Error> {
        write_in_place::<Yaml>(current, target, result, pairing)
    }
}

impl EditsInPlace for Yaml {
    fn write_canonical(result: &Node<YamlLeaf>) -> Result<String, Refusal> {
        let mut out = Yaml::emit(result);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        Ok(out)
    }

    fn edit(
        body: &str,
        target: &Node<YamlLeaf>,
        result: &Node<YamlLeaf>,
        pairing: &Pairing,
    ) -> Result<String, Error> {
        super::yaml_edit::edit(body, target, result, pairing)
    }

    /// A canonical first apply is read back too: a value that came back as another
    /// type would land with exit 0 and then fail every later run.
    fn reads_back(text: &str, result: &Node<YamlLeaf>, how: Written) -> Result<(), Refusal> {
        let read = Yaml::parse(text.as_bytes());
        let difference = match &read {
            Ok(got) => match result.first_difference(got) {
                None => return Ok(()),
                difference => difference,
            },
            Err(_) => None,
        };
        let why = match (how, read) {
            (Written::Canonically, _) => {
                "what a first apply would write does not read back as the result"
            }
            (Written::InPlace, Ok(_)) if holds_an_alias(text) => {
                "the edited text does not read back as the result, as when an edit changes a \
                 node an alias still refers to"
            }
            (Written::InPlace, Ok(_)) => "the edited text does not read back as the result",
            (Written::InPlace, Err(ParseFailure::TooLarge)) => {
                "the edited text would expand past the alias budget, as when an edit grows a \
                 node an alias still refers to"
            }
            (Written::InPlace, Err(ParseFailure::Syntax(message)))
                if message.contains(UNKNOWN_ANCHOR) =>
            {
                "an alias would be left without its anchor, as when an edit removes or \
                 re-renders an anchored node the alias still refers to"
            }
            (Written::InPlace, Err(_)) => "the edited text does not parse",
        };
        let refusal = Refusal::because(why);
        Err(match difference {
            Some(path) => refusal.at(path),
            None => refusal,
        })
    }
}

/// What saphyr says of an alias with no anchor before it.
const UNKNOWN_ANCHOR: &str = "found unknown anchor";

fn holds_an_alias(text: &str) -> bool {
    events(text)
        .map_while(Result::ok)
        .any(|(event, _)| matches!(event, Event::Alias(_)))
}

/// `value`, with a scalar resolved to its type by YAML 1.2's core schema:
/// quoted and block text is a string, plain text is what [`core_scalar`] says,
/// one of the schema's own tags makes plain text that type or, where it does not
/// fit, a `BadValue`, and any other tag stays on the value. The reader and the
/// editor both read every scalar through here. saphyr's own resolver takes less than
/// the schema after a tag (`!!int 0x10`, `!!bool True`), and gives an integer past
/// `i64` as the nearest float.
pub(super) fn resolved<'a, 'input>(
    value: &'a saphyr::Yaml<'input>,
) -> Cow<'a, saphyr::Yaml<'input>> {
    use saphyr::Scalar;
    let saphyr::Yaml::Representation(text, style, tag) = value else {
        return Cow::Borrowed(value);
    };
    let as_string = || Some(Scalar::String(text.clone()));
    let scalar = match tag {
        Some(tag) if !tag.is_yaml_core_schema() => {
            let value = Box::new(saphyr::Yaml::Value(Scalar::String(text.clone())));
            return Cow::Owned(saphyr::Yaml::Tagged(tag.clone(), value));
        }
        _ if *style != saphyr::ScalarStyle::Plain => as_string(),
        None => core_scalar(text).or_else(as_string),
        Some(tag) => match tag.suffix.as_str() {
            "str" => as_string(),
            "null" => core_scalar(text).filter(Scalar::is_null),
            "bool" => core_scalar(text).filter(Scalar::is_boolean),
            "int" => core_scalar(text).filter(Scalar::is_integer),
            "float" => core_float(text).map(|float| Scalar::FloatingPoint(float.into())),
            _ => None,
        },
    };
    Cow::Owned(scalar.map_or(saphyr::Yaml::BadValue, saphyr::Yaml::Value))
}

/// What YAML 1.2's core schema reads plain `text` as, `None` for a string. An
/// integer outside `i64` is not told from its float here (see
/// [`integer_outside_i64`]).
fn core_scalar(text: &str) -> Option<saphyr::Scalar<'static>> {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => Some(saphyr::Scalar::Null),
        "true" | "True" | "TRUE" => Some(saphyr::Scalar::Boolean(true)),
        "false" | "False" | "FALSE" => Some(saphyr::Scalar::Boolean(false)),
        _ => match core_integer(text) {
            Some(Ok(integer)) => Some(saphyr::Scalar::Integer(integer)),
            _ => core_float(text).map(|float| saphyr::Scalar::FloatingPoint(float.into())),
        },
    }
}

/// `text` as a core-schema integer (`[-+]?[0-9]+`, `0o[0-7]+` or
/// `0x[0-9a-fA-F]+`), an error when it does not fit in an `i64`; `None` when it is
/// not one.
fn core_integer(text: &str) -> Option<Result<i64, std::num::ParseIntError>> {
    let (digits, radix) = match (text.strip_prefix("0x"), text.strip_prefix("0o")) {
        (Some(hex), _) => (hex, 16),
        (_, Some(octal)) => (octal, 8),
        _ => (text.strip_prefix(['+', '-']).unwrap_or(text), 10),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    Some(match radix {
        10 => text.parse(),
        _ => i64::from_str_radix(digits, radix),
    })
}

/// `text` as a core-schema float
/// (`[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`, `[-+]?.inf` or
/// `.nan`), a decimal integer included.
fn core_float(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if matches!(unsigned, ".inf" | ".Inf" | ".INF") {
        let is_negative = text.starts_with('-');
        return Some(if is_negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if matches!(text, ".nan" | ".NaN" | ".NAN") {
        return Some(f64::NAN);
    }
    // Rust reads each float of the schema, and beyond them only names
    // (`inf`, `nan`), which hold other letters.
    unsigned
        .bytes()
        .all(|b| b.is_ascii_digit() || b".eE+-".contains(&b))
        .then(|| text.parse().ok())?
}

/// The last entry [`Yaml::decode`] has met of one key.
struct LastEntry<'a, 'input> {
    /// Its position among the mapping's entries.
    at: usize,
    value: &'a saphyr::Yaml<'input>,
    /// Whether its key is a string.
    is_string: bool,
}

/// Why a mapping is refused for one key written twice (see [`Yaml::decode`]).
const TWICE: &str = "a mapping key written twice, not both times as a string";

/// The string a scalar mapping key `scalar` is to the reconcile, whose keys
/// are strings: a string's own text, an integer in decimal (`0x10` is `16`),
/// a bool as `true` or `false`, a finite float as [`render_f64`] spells it and
/// any other as YAML does (`.inf`, `-.inf`, `.nan`); or, for a null key, what
/// to refuse it as. kubectl's YAML layer (sigs.k8s.io/yaml) keys a map by such
/// strings too, though it spells floats in 32-bit precision, so a DESIRED
/// whose names are strings, as a Nix attrset's are, manages an app's `200:` as
/// `"200"`. The reader and the in-place writer both name entries through it,
/// so they agree.
pub(super) fn key_string(scalar: &saphyr::Scalar) -> Result<String, &'static str> {
    match scalar {
        saphyr::Scalar::String(s) => Ok(s.to_string()),
        saphyr::Scalar::Integer(i) => Ok(i.to_string()),
        saphyr::Scalar::Boolean(b) => Ok(b.to_string()),
        saphyr::Scalar::FloatingPoint(f) if f.is_finite() => Ok(render_f64(f.into_inner())),
        saphyr::Scalar::FloatingPoint(f) => Ok(yaml_float(f.into_inner()).into_owned()),
        saphyr::Scalar::Null => Err("a null mapping key"),
    }
}

/// What a number key is equal to as a number, for the readers that compare
/// keys by value: an integer, or a float with no fraction, in decimal (`1` and
/// `1.0` are `"1"`, `0.0` and `-0.0` are `"0"`), any other float as
/// [`key_string`] spells it. `None` for a key that is not a number.
fn numeric_identity(scalar: &saphyr::Scalar) -> Option<String> {
    const I64_RANGE: f64 = 9_223_372_036_854_775_808.0;
    match scalar {
        saphyr::Scalar::Integer(i) => Some(i.to_string()),
        saphyr::Scalar::FloatingPoint(f)
            if f.fract() == 0.0 && (-I64_RANGE..I64_RANGE).contains(&f.into_inner()) =>
        {
            Some((f.into_inner() as i64).to_string())
        }
        saphyr::Scalar::FloatingPoint(_) => key_string(scalar).ok(),
        _ => None,
    }
}

/// Whether `text`, a plain number key YAML 1.2 reads, is a number of the same
/// value to a YAML 1.1 reader (PyYAML, or go-yaml v2, which sigs.k8s.io/yaml
/// uses): a decimal integer that is the same in octal when it has a leading
/// zero (`07`), hex, a float with a `.`, a digit before it when signed and a
/// signed exponent if any, or `.inf` and `.nan`. YAML 1.1 reads `0o17`, `1e3`
/// and `-.5` as strings and `017` as octal, so such a key would name another
/// entry there.
fn reads_alike_in_yaml_1_1(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned.bytes().all(|b| b.is_ascii_digit()) {
        let octal = unsigned
            .starts_with('0')
            .then(|| u64::from_str_radix(unsigned, 8).ok());
        return octal.is_none_or(|octal| octal.is_some() && octal == unsigned.parse().ok());
    }
    if unsigned.starts_with("0x")
        || matches!(
            unsigned,
            ".inf" | ".Inf" | ".INF" | ".nan" | ".NaN" | ".NAN"
        )
    {
        return true;
    }
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let signed = unsigned.len() < text.len();
    mantissa.contains('.')
        && !(signed && mantissa.starts_with('.'))
        && exponent.is_none_or(|exponent| exponent.starts_with(['+', '-']))
}

/// `text`, one scalar with any tag and anchor before it, as a mapping key
/// [`Yaml::decode`] reads it: its [`key_string`], and its kind.
/// `None` when it is not one such key. The in-place writer asks this of a key
/// that is not a string when it re-renders the entry without the key's tags,
/// to check the key's own text still reads as the same key.
pub(super) fn read_key(text: &str) -> Option<(String, KeyKind)> {
    let documents = BoundedText::try_from(text).ok()?.load().ok()?;
    let [document] = documents.as_slice() else {
        return None;
    };
    if integer_outside_i64(document).is_some() {
        return None;
    }
    let saphyr::Yaml::Value(scalar) = &*resolved(document) else {
        return None;
    };
    let key = key_string(scalar).ok()?;
    Some((key, KeyKind::of(scalar)))
}

/// Whether `key`, written plain, reads back as itself and as a key of `kind`
/// other than a string, to a YAML 1.2 reader and a YAML 1.1 one alike: it is
/// that kind's canonical spelling ([`key_string`]), so `500`, `1.5` and `true`
/// do, and `1e+300` (a string to YAML 1.1) and `007` do not.
pub(super) fn reads_as_plain_key(key: &str, kind: KeyKind) -> bool {
    kind != KeyKind::String
        && read_key(key) == Some((key.to_string(), kind))
        && (kind == KeyKind::Bool || reads_alike_in_yaml_1_1(key))
}

/// The literal of `value` when it is a plain scalar the core schema reads as
/// an integer (untagged or `!!int`) and it does not fit in an `i64`.
fn integer_outside_i64<'a>(value: &'a saphyr::Yaml<'_>) -> Option<&'a str> {
    let saphyr::Yaml::Representation(text, saphyr::ScalarStyle::Plain, tag) = value else {
        return None;
    };
    let read_as_integer = tag
        .as_ref()
        .is_none_or(|tag| tag.is_yaml_core_schema() && tag.suffix == "int");
    (read_as_integer && matches!(core_integer(text), Some(Err(_)))).then_some(text)
}

/// Whether the parser gives the root of the document `text` holds, a node with no
/// text, a place in it: its anchor, or the `...` that closes the document.
fn empty_root_has_a_place(text: &str) -> bool {
    events(text)
        .flatten()
        .any(|(event, span)| matches!(event, Event::Scalar(..)) && !span.is_empty())
}

/// A YAML text that passed [`check_expansion`], and so is safe to load without a limit
/// of the loader's own.
struct BoundedText<'t>(&'t str);

impl<'t> TryFrom<&'t str> for BoundedText<'t> {
    type Error = ParseFailure;

    fn try_from(text: &'t str) -> Result<Self, ParseFailure> {
        check_expansion(text)?;
        Ok(BoundedText(text))
    }
}

impl<'t> BoundedText<'t> {
    /// The documents of the text, each scalar as it is written. A key written twice
    /// keeps its last entry.
    fn load(self) -> Result<Vec<saphyr::Yaml<'t>>, ScanError> {
        let mut loader = saphyr::YamlLoader::default();
        loader.early_parse(false);
        loader.allow_duplicate_keys(true);
        loader.alias_limit(usize::MAX);
        for event in events(self.0) {
            let (event, span) = event?;
            loader.on_event(event, span);
        }
        // The loader keeps an error to itself, and what it has loaded is then wrong.
        match loader.error() {
            Some(error) => Err(error.clone()),
            None => Ok(loader.into_documents()),
        }
    }
}

/// The parser's events over `text` and where each is, for every reading of it.
/// They differ from the parser's own in the value of a block scalar that runs
/// to the end of the text, which the parser reads as if a line break followed.
pub(super) fn events(
    text: &str,
) -> impl Iterator<Item = Result<(Event<'_>, Span), ScanError>> + '_ {
    let length = text.chars().count();
    Parser::new_from_iter(text.chars()).map(move |event| {
        let (mut event, span) = event?;
        if let Event::Scalar(value, ScalarStyle::Literal | ScalarStyle::Folded, ..) = &mut event {
            if span.end.index() >= length {
                let start = text.char_indices().nth(span.start.index());
                let held = start
                    .ok_or(UnlikeTheText)
                    .and_then(|(at, _)| LastBlockScalar::try_from(&text[at..]))
                    .and_then(|block| block.value(value).map(str::to_owned))
                    .map_err(|UnlikeTheText| {
                        ScanError::new_str(span.start, "a block scalar is not where it was read")
                    })?;
                *value = Cow::Owned(held);
            }
        }
        Ok((event, span))
    })
}

/// The block scalar a text ends in.
struct LastBlockScalar<'t> {
    /// Its header, `|` or `>`, up to any comment.
    header: &'t str,
    /// Its lines, to the end of the text, with `\n` for every line break.
    lines: String,
}

/// The parser's place or value for a block scalar does not fit the text.
struct UnlikeTheText;

impl<'t> TryFrom<&'t str> for LastBlockScalar<'t> {
    type Error = UnlikeTheText;

    /// From the scalar's text, any anchor and tag before it included.
    fn try_from(node: &'t str) -> Result<Self, UnlikeTheText> {
        let mut block = node;
        while let Some(length) = block.property_len() {
            block = block[length..].after_blanks();
        }
        if !block.starts_with(['|', '>']) {
            return Err(UnlikeTheText);
        }
        let (header, rest) =
            block.split_at(block.find([' ', '\t', '\r', '\n']).unwrap_or(block.len()));
        let line_break = rest.trim_start_matches(|c| c != '\r' && c != '\n');
        let lines = line_break
            .strip_prefix("\r\n")
            .or_else(|| line_break.strip_prefix(['\r', '\n']))
            .unwrap_or("");
        Ok(LastBlockScalar {
            header,
            lines: lines.replace("\r\n", "\n").replace('\r', "\n"),
        })
    }
}

impl LastBlockScalar<'_> {
    /// What the scalar holds, when the parser reads it as `read`: where no line break
    /// ends the last line, the parser adds one.
    fn value<'r>(&self, read: &'r str) -> Result<&'r str, UnlikeTheText> {
        let last_line = self.lines.rsplit('\n').next().unwrap_or("");
        if last_line.is_empty() {
            return Ok(read);
        }
        let Some(first_text) = read.split('\n').position(|line| !line.is_empty()) else {
            let ended_lines = self.lines.matches('\n').count();
            return Ok(&read[..ended_lines.min(read.len())]);
        };
        let indent = self
            .indentation_lost_in(read, first_text)
            .ok_or(UnlikeTheText)?;
        let holds_text = last_line.len() > indent;
        let is_kept_blank_line = last_line.len() == indent && self.header.contains('+');
        Ok(if holds_text || is_kept_blank_line {
            read.strip_suffix('\n').unwrap_or(read)
        } else {
            read
        })
    }

    /// How far the scalar's lines are indented: what line `number` has lost in the
    /// value the parser `read`. The two count lines alike up to the first with text.
    fn indentation_lost_in(&self, read: &str, number: usize) -> Option<usize> {
        let width = |text: &str| {
            let line = text.split('\n').nth(number)?;
            Some(line.len() - line.trim_start_matches(' ').len())
        };
        width(&self.lines)?.checked_sub(width(read)?)
    }
}

/// Refuses `text` if loading it would build a tree nested deeper than
/// `MAX_DEPTH` ([`ParseFailure::TooDeep`]) or copy more than
/// `MAX_EXPANDED_BYTES` for its shared values ([`ParseFailure::TooLarge`]),
/// measured from the parser's event stream before any tree is built.
///
/// saphyr bounds only flow nesting and the number of values aliases make, however
/// large each is. A deeper tree recurses past the stack while it loads (a mapping
/// key is hashed, an alias cloned), and again when it is walked or dropped. Loading
/// also copies the node an alias names into the alias's place, so a few hundred
/// bytes of aliases to aliases can expand tenfold per line until memory runs out.
/// An alias therefore counts as deep and as large as the node it names. The loader
/// also keeps a copy of every anchored node until it is done. Only those copies
/// count toward the budget, a copied scalar only for its text (see
/// `Extent::copy_cost`), and the text of a kept tag, which is a copy per node (see
/// `kept_tag_len`): a file that shares nothing takes memory in proportion to its
/// own size. The copies are summed over the whole stream, which is loaded before a
/// second document is refused. The scan reads the same [`events`] as the loader in
/// `Yaml::parse`, so text that fails to parse passes here for the loader to report.
fn check_expansion(text: &str) -> Result<(), ParseFailure> {
    struct OpenCollection {
        anchor: usize,
        deepest_child: usize,
        expanded: u64,
    }

    /// How deep a finished node nests and how large it expands to.
    #[derive(Clone, Copy, Default)]
    struct Extent {
        depth: usize,
        expanded: u64,
    }

    impl Extent {
        /// What one more copy of the node costs: a container its whole
        /// expanded size, a scalar only its text. Copying scalars grows memory
        /// only in proportion to the file; growing it exponentially takes a
        /// shared container.
        fn copy_cost(self) -> u64 {
            if self.depth == 0 {
                self.expanded.saturating_sub(EXPANDED_VALUE_COST)
            } else {
                self.expanded
            }
        }
    }

    fn tag_len(tag: &saphyr_parser::Tag) -> u64 {
        (tag.handle.len() + tag.suffix.len()) as u64
    }

    /// The length of a tag outside the core schema, which saphyr keeps on any
    /// node and `decode` refuses only after the load. Its text is a copy per
    /// node, even when a `%TAG` directive wrote it once, so it counts as a copy
    /// on every node that carries it. A core tag's handle is fixed and its
    /// suffix written out on the node, so it counts only where the node is
    /// copied.
    fn kept_tag_len(tag: Option<&saphyr_parser::Tag>) -> u64 {
        tag.filter(|tag| !tag.is_yaml_core_schema())
            .map_or(0, tag_len)
    }

    let mut anchors: HashMap<usize, Extent> = HashMap::new();
    let mut open: Vec<OpenCollection> = Vec::new();
    let mut copied: u64 = 0;
    for event in events(text) {
        let Ok((event, _)) = event else {
            return if copied > MAX_EXPANDED_BYTES {
                Err(ParseFailure::TooLarge)
            } else {
                Ok(())
            };
        };
        let (anchor, extent) = match event {
            Event::SequenceStart(anchor, tag) | Event::MappingStart(anchor, tag) => {
                if open.len() == MAX_DEPTH {
                    return Err(ParseFailure::TooDeep);
                }
                let tag_len = kept_tag_len(tag.as_deref());
                copied = copied.saturating_add(tag_len);
                open.push(OpenCollection {
                    anchor,
                    deepest_child: 0,
                    expanded: EXPANDED_VALUE_COST.saturating_add(tag_len),
                });
                continue;
            }
            Event::SequenceEnd | Event::MappingEnd => match open.pop() {
                Some(closed) => (
                    closed.anchor,
                    Extent {
                        depth: closed.deepest_child + 1,
                        expanded: closed.expanded,
                    },
                ),
                None => continue,
            },
            Event::Scalar(value, _, anchor, tag) => {
                copied = copied.saturating_add(kept_tag_len(tag.as_deref()));
                // The loader keeps a scalar's tag, core or not, on the
                // unresolved node `decode` resolves later.
                let expanded = EXPANDED_VALUE_COST
                    .saturating_add(value.len() as u64)
                    .saturating_add(tag.as_deref().map_or(0, tag_len));
                (anchor, Extent { depth: 0, expanded })
            }
            Event::Alias(anchor) => {
                // Only a node read to its end has an entry. saphyr reads an alias
                // to one still open as no value, and as a key loses the entry.
                let Some(&named) = anchors.get(&anchor) else {
                    return Err(ParseFailure::Unsupported(
                        "an alias inside the value it names",
                    ));
                };
                copied = copied.saturating_add(named.copy_cost());
                (0, named)
            }
            _ => continue,
        };
        if anchor != 0 {
            copied = copied.saturating_add(extent.copy_cost());
            anchors.insert(anchor, extent);
        }
        if copied > MAX_EXPANDED_BYTES {
            return Err(ParseFailure::TooLarge);
        }
        if open.len() + extent.depth > MAX_DEPTH {
            return Err(ParseFailure::TooDeep);
        }
        if let Some(parent) = open.last_mut() {
            parent.deepest_child = parent.deepest_child.max(extent.depth);
            parent.expanded = parent.expanded.saturating_add(extent.expanded);
        }
    }
    Ok(())
}

/// `yaml` as saphyr emits it, minus the leading `---\n` document marker it always
/// writes, which config output does not want. saphyr writes no trailing newline.
pub(super) fn emit_without_marker(yaml: &saphyr::Yaml) -> String {
    let mut buf = String::new();
    saphyr::YamlEmitter::new(&mut buf)
        .dump(yaml)
        .expect("emitting YAML");
    match buf.strip_prefix("---\n") {
        Some(body) => body.to_string(),
        None => buf,
    }
}

impl From<&YamlLeaf> for saphyr::Yaml<'static> {
    fn from(yaml_leaf: &YamlLeaf) -> saphyr::Yaml<'static> {
        match yaml_leaf {
            YamlLeaf::Null => saphyr::Yaml::Value(saphyr::Scalar::Null),
            YamlLeaf::Bool(b) => saphyr::Yaml::Value(saphyr::Scalar::Boolean(*b)),
            YamlLeaf::Int(i) => saphyr::Yaml::Value(saphyr::Scalar::Integer(*i)),
            YamlLeaf::Float(f) => {
                saphyr::Yaml::Representation(yaml_float(f.0), saphyr::ScalarStyle::Plain, None)
            }
            YamlLeaf::String(s) => yaml_string(s.clone()),
        }
    }
}

/// A float spelled so any YAML reader takes it back as the same float: the
/// shortest round-tripping digits with a `.` in the mantissa and, when there is
/// an exponent, an explicit sign on it, both of which a YAML 1.1 reader (PyYAML,
/// Psych) needs to see a float; or `.inf`, `-.inf` and `.nan`. saphyr's emitter
/// writes a float through Rust's `Display`, which has no exponents: `1e300` is a
/// one and 300 zeros.
///
/// It is emitted as an unresolved representation, so the emitter writes it as
/// spelled; an encoded tree is only ever read back as text.
fn yaml_float(f: f64) -> Cow<'static, str> {
    if f.is_nan() {
        return Cow::Borrowed(".nan");
    }
    if f.is_infinite() {
        return Cow::Borrowed(if f.is_sign_positive() {
            ".inf"
        } else {
            "-.inf"
        });
    }
    let shortest = render_f64(f);
    match shortest.split_once('e') {
        Some((mantissa, exponent)) if !mantissa.contains('.') => {
            Cow::Owned(format!("{mantissa}.0e{exponent}"))
        }
        _ => Cow::Owned(shortest),
    }
}

/// A YAML string scalar node from an owned `String`, double-quoted whenever
/// [`must_quote`] says its plain form could read back as anything else. Shared
/// with [`super::yaml_edit`].
pub(super) fn yaml_string(s: String) -> saphyr::Yaml<'static> {
    if must_quote(&s) {
        return saphyr::Yaml::Representation(
            Cow::Owned(double_quoted_body(&s)),
            saphyr::ScalarStyle::DoubleQuoted,
            None,
        );
    }
    saphyr::Yaml::Value(saphyr::Scalar::String(Cow::Owned(s)))
}

/// Whether `s` has to be double-quoted, though saphyr's emitter would write it
/// plain: a YAML 1.2 reader (saphyr's own loader included) or a YAML 1.1 one
/// (PyYAML, go-yaml v2, Psych) would read the plain form as a bool, null,
/// number or date, or would fail on a character in it.
///
/// saphyr misses the YAML 1.1 words in any case (`y`, `oFf`; Psych ignores case)
/// and number shapes (`0b101`, `1_000`, `2001-01-01`), and the characters in
/// [`must_escape`]. Everything saphyr does quote is left to it. Quoting a
/// string needlessly costs nothing; leaving one plain that needed quotes
/// changes its type.
fn must_quote(s: &str) -> bool {
    const RESERVED_WORDS: &[&str] = &[
        "y", "n", "yes", "no", "true", "false", "on", "off", "null", "~",
    ];
    RESERVED_WORDS
        .iter()
        .any(|word| word.eq_ignore_ascii_case(s))
        || looks_numeric(s)
        || s.chars().any(must_escape)
}

/// Whether a YAML 1.1 or 1.2 reader could take plain `s` for a number or a
/// date, or fail on it as a malformed one. Deliberately broader than any one
/// schema. Readers differ in how many signs they take and in where they allow
/// `_` (go-yaml v2 drops every one), so this looks past all leading signs and,
/// for the prefix tests, past every `_`. It matches a `.` (`.inf`, `.5`) or a
/// radix prefix (`0b`, `0o`, `0x`) there, and also anything made only of
/// digits and `_ . : e E + -` that starts with a digit or `_`, which covers
/// integers, floats, sexagesimals (`1:30`) and dates (`2001-01-01`).
fn looks_numeric(s: &str) -> bool {
    let unsigned = s.trim_start_matches(['+', '-']);
    if unsigned.is_empty() {
        return false;
    }
    let compact: String = unsigned.chars().filter(|&c| c != '_').collect();
    let mut chars = compact.chars();
    match (chars.next(), chars.next()) {
        (Some('.'), _) | (Some('0'), Some('b' | 'B' | 'o' | 'O' | 'x' | 'X')) => true,
        (None | Some('0'..='9'), _) => unsigned
            .bytes()
            .all(|b| b.is_ascii_digit() || b"_.:eE+-".contains(&b)),
        _ => false,
    }
}

/// Whether `c` can only appear escaped. Outside YAML's printable set: C0
/// controls other than tab, LF and CR; DEL; C1 controls other than U+0085;
/// U+FFFE and U+FFFF. Line breaks to a YAML 1.1 reader: U+0085, U+2028 and
/// U+2029. And U+FEFF, which every reader drops as a byte-order mark when it
/// opens the file.
fn must_escape(c: char) -> bool {
    matches!(
        c,
        '\0'..='\x08'
            | '\x0b'
            | '\x0c'
            | '\x0e'..='\x1f'
            | '\x7f'..='\u{9f}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{feff}'
            | '\u{fffe}'
            | '\u{ffff}'
    )
}

/// The inside of `s` as a double-quoted scalar. It uses only escapes JSON
/// shares, so a string written into JSON-style flow YAML stays JSON.
fn double_quoted_body(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if must_escape(c) => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::within_a_minute;
    use rstest::rstest;

    fn yaml_to_node(text: &str) -> Option<Node<YamlLeaf>> {
        Yaml::parse(text.as_bytes()).ok()
    }

    /// What a first apply writes for `node`, once it has read back as `node`.
    fn write_canonical(node: &Node<YamlLeaf>) -> Result<String, Error> {
        let pairing = Pairing::default();
        let written = write_in_place::<Yaml>(b"", &Node::empty_map(), node, &pairing)?;
        Ok(String::from_utf8(written).expect("canonical YAML is UTF-8"))
    }

    /// `text`, if it reads back as `node` the way a first apply's text must.
    fn reads_back_as(text: String, node: &Node<YamlLeaf>) -> Result<String, Error> {
        Yaml::reads_back(&text, node, Written::Canonically).map_err(|refusal| {
            Error::UnsafeEdit {
                kind: Yaml::KIND,
                refusal,
            }
        })?;
        Ok(text)
    }

    #[test]
    fn a_refused_write_blames_an_alias_only_where_there_is_one() {
        let node = string_map(&[("k", "v")]);
        for (text, how, why, at) in [
            (
                "k: [\n",
                Written::Canonically,
                "what a first apply would write does not read back as the result",
                false,
            ),
            (
                "k: [\n",
                Written::InPlace,
                "the edited text does not parse",
                false,
            ),
            (
                "k: w\n",
                Written::InPlace,
                "the edited text does not read back as the result",
                true,
            ),
            (
                "k: &a w\nl: *a\n",
                Written::InPlace,
                "the edited text does not read back as the result, as when an edit changes a \
                 node an alias still refers to",
                true,
            ),
            (
                "k: *a\n",
                Written::InPlace,
                "an alias would be left without its anchor, as when an edit removes or \
                 re-renders an anchored node the alias still refers to",
                false,
            ),
        ] {
            let refusal = Yaml::reads_back(text, &node, how).unwrap_err();
            assert_eq!(refusal.why, why, "{text:?} {how:?}");
            assert_eq!(refusal.at.is_some(), at, "{text:?} {how:?}");
        }
    }

    fn leaf(node: &Node<YamlLeaf>, key: &str) -> YamlLeaf {
        match &node.as_map().unwrap()[key] {
            Node::Leaf(l) => l.clone(),
            other => panic!("expected leaf at {key}, got {other:?}"),
        }
    }

    #[test]
    fn from_yaml_maps_scalars_and_structure() {
        let node =
            yaml_to_node("a: 1\nb: true\nc: hello\nd:\n  - 1\n  - 2\ne:\n  f: null\ng: 2.5\n")
                .unwrap();
        assert_eq!(leaf(&node, "a"), YamlLeaf::Int(1));
        assert_eq!(leaf(&node, "b"), YamlLeaf::Bool(true));
        assert_eq!(leaf(&node, "c"), YamlLeaf::String("hello".to_string()));
        assert_eq!(leaf(&node, "g"), YamlLeaf::Float(CanonicalF64(2.5)));
        assert_eq!(
            node.as_map().unwrap()["d"],
            Node::Array(vec![
                Node::Leaf(YamlLeaf::Int(1)),
                Node::Leaf(YamlLeaf::Int(2))
            ])
        );
        assert_eq!(
            node.as_map().unwrap()["e"].as_map().unwrap()["f"],
            Node::Leaf(YamlLeaf::Null)
        );
    }

    #[test]
    fn yaml_round_trips_through_node() {
        // Round-trip: text -> Node -> text -> Node is identity.
        let node = yaml_to_node(
            "s: hi\nb: false\ni: -7\nf: 1.5\nseq:\n  - 1\n  - x\nm:\n  deep:\n    k: v\n",
        )
        .unwrap();
        let back = yaml_to_node(&write_canonical(&node).unwrap()).unwrap();
        assert_eq!(back, node);
    }

    fn string_map(entries: &[(&str, &str)]) -> Node<YamlLeaf> {
        Node::Map(
            entries
                .iter()
                .map(|(key, value)| {
                    (
                        key.to_string(),
                        Node::Leaf(YamlLeaf::String(value.to_string())),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn a_string_another_reader_would_retype_is_quoted() {
        for s in [
            "0o17",
            "+.inf",
            "+.Inf",
            "+.iNf",
            "+.nan",
            "+.e+1",
            "tRuE",
            "nO",
            "oFf",
            "NuLl",
            "yES",
            "+_1",
            "+_",
            "_",
            "0_x1f",
            "0_o7",
            "+0_x1",
            "++1",
            "+-1",
            "y",
            "Y",
            "n",
            "N",
            "yes",
            "No",
            "off",
            "ON",
            "0b101",
            "0B1",
            "0X1f",
            "0O7",
            "1_000",
            "2001-01-01",
            "0777",
            "+12",
            "1.2.3",
            "190:20:30",
            "1e5",
            "true",
            "null",
            "~",
        ] {
            let text = write_canonical(&string_map(&[("k", s), (s, "v")])).unwrap();
            assert_eq!(text, format!("k: \"{s}\"\n\"{s}\": v\n"), "{s:?}");
        }
    }

    #[test]
    fn an_ordinary_string_stays_plain() {
        for s in [
            "hello",
            "v1.2.3",
            "x86_64",
            "1h30m",
            "e5",
            "yes please",
            "Off-by-one",
            "0.5ms",
            "infinity_war",
            "-",
            "a-1",
        ] {
            let quoted = write_canonical(&string_map(&[("k", s)]))
                .unwrap()
                .starts_with("k: \"");
            assert_eq!(quoted, s == "-", "{s:?}");
        }
    }

    /// YAML 1.2 caps an implicit key at 1024 characters, its quotes included,
    /// and PyYAML and Psych refuse a longer one; it must be written `? key`.
    #[test]
    fn a_key_past_1024_characters_is_written_explicitly() {
        let plain = |n: usize| "k".repeat(n);
        let quoted = |n: usize| "0".repeat(n - 2);
        for (key, text, explicit) in [
            (plain(1024), plain(1024), false),
            (plain(1025), plain(1025), true),
            (quoted(1024), format!("\"{}\"", quoted(1024)), false),
            (quoted(1025), format!("\"{}\"", quoted(1025)), true),
        ] {
            let written = write_canonical(&string_map(&[(&key, "v")])).unwrap();
            let expected = if explicit {
                format!("? {text}\n: v\n")
            } else {
                format!("{text}: v\n")
            };
            assert_eq!(written, expected, "{} characters", text.chars().count());
        }
        for (count, explicit) in [(1024, false), (1025, true)] {
            let wide = "\u{e9}".repeat(count);
            let written = write_canonical(&string_map(&[(&wide, "v")])).unwrap();
            assert_eq!(written.starts_with("? "), explicit, "{count} characters");
        }
        let (first, second) = (plain(1025), "q".repeat(1025));
        let both = write_canonical(&string_map(&[(&first, "1"), (&second, "2")])).unwrap();
        assert_eq!(both, format!("? {first}\n: \"1\"\n? {second}\n: \"2\"\n"));
        let long = plain(1025);
        let nested = yaml_to_node(&format!("a:\n  - b: 1\n    ? {long}\n    : [1]\n")).unwrap();
        assert_eq!(
            write_canonical(&nested).unwrap(),
            format!("a:\n  - b: 1\n    ? {long}\n    :\n      - 1\n")
        );
    }

    #[test]
    fn a_line_break_or_control_character_is_escaped() {
        let text = write_canonical(&string_map(&[
            ("nel", "a\u{85}b"),
            ("ls", "a\u{2028}b"),
            ("ps", "a\u{2029}b"),
            ("controls", "\x07\x08\x0b\x0c\x1b\x7f\u{9f}\u{fffe}"),
            ("mixed", "\"\\\n\r\t\u{2028}"),
            ("\u{feff}bom", "\u{feff}"),
        ]))
        .unwrap();
        assert_eq!(
            text,
            "nel: \"a\\u0085b\"\nls: \"a\\u2028b\"\nps: \"a\\u2029b\"\n\
             controls: \"\\u0007\\b\\u000b\\f\\u001b\\u007f\\u009f\\ufffe\"\n\
             mixed: \"\\\"\\\\\\n\\r\\t\\u2028\"\n\"\\ufeffbom\": \"\\ufeff\"\n"
        );
    }

    /// Every char of the Basic Multilingual Plane, and a sample above it, alone
    /// and inside a word, as a key and as a value. One outside YAML 1.2's
    /// `c-printable`, or one a reader takes for a line break or a byte-order
    /// mark, must never be written raw.
    #[test]
    fn every_character_reads_back_as_written() {
        fn printable(c: char) -> bool {
            matches!(
                c,
                '\t' | '\n'
                    | '\r'
                    | ' '..='~'
                    | '\u{85}'
                    | '\u{a0}'..='\u{d7ff}'
                    | '\u{e000}'..='\u{fffd}'
                    | '\u{10000}'..
            )
        }
        let raw_breaks_a_reader = ['\u{85}', '\u{2028}', '\u{2029}', '\u{feff}'];
        let mut checked = 0;
        for c in (0..=0xffff_u32).chain((0x1_0000..=0x10_ffff).step_by(0x3f1)) {
            let Some(c) = char::from_u32(c) else {
                continue;
            };
            let (alone, inside) = (c.to_string(), format!("a{c}b"));
            let node = string_map(&[(&alone, &alone), (&inside, &inside)]);
            let text = write_canonical(&node)
                .unwrap_or_else(|_| panic!("U+{:04X} did not read back", u32::from(c)));
            let may_be_raw = printable(c) && !raw_breaks_a_reader.contains(&c);
            assert!(
                may_be_raw || !text.contains(c),
                "U+{:04X} was written raw: {text:?}",
                u32::from(c)
            );
            checked += 1;
        }
        assert!(checked > 63_000, "only {checked} characters checked");
    }

    #[test]
    fn a_text_that_reads_back_as_something_else_is_refused() {
        let node = string_map(&[("mode", "0o644")]);
        assert!(reads_back_as("mode: \"0o644\"\n".to_string(), &node).is_ok());
        let refusal = reads_back_as("x: 1\nmode: 0o644\n".to_string(), &node).unwrap_err();
        assert_eq!(
            refusal.to_string(),
            "cannot safely edit this YAML at `mode`: what a first apply would write \
             does not read back as the result; aborting rather than risk corrupting \
             the file"
        );
    }

    #[test]
    fn a_plain_scalar_is_resolved_by_the_core_schema() {
        let null = || YamlLeaf::Null;
        let float = |f: f64| YamlLeaf::Float(CanonicalF64(f));
        let string = |s: &str| YamlLeaf::String(s.to_string());
        let cases = [
            ("", null()),
            ("~", null()),
            ("null", null()),
            ("Null", null()),
            ("NULL", null()),
            ("&a", null()),
            ("!!null", null()),
            ("!!null Null", null()),
            ("true", YamlLeaf::Bool(true)),
            ("True", YamlLeaf::Bool(true)),
            ("&a TRUE", YamlLeaf::Bool(true)),
            ("!!bool True", YamlLeaf::Bool(true)),
            ("false", YamlLeaf::Bool(false)),
            ("False", YamlLeaf::Bool(false)),
            ("FALSE", YamlLeaf::Bool(false)),
            ("-017", YamlLeaf::Int(-17)),
            ("+5", YamlLeaf::Int(5)),
            ("0x1F", YamlLeaf::Int(31)),
            ("!!int 0o17", YamlLeaf::Int(15)),
            ("1.", float(1.0)),
            ("-.5E+1", float(-5.0)),
            ("!!float 1", float(1.0)),
            ("!!float 99999999999999999999", float(1e20)),
            ("+.Inf", float(f64::INFINITY)),
            ("-.INF", float(f64::NEG_INFINITY)),
            (".NaN", float(f64::NAN)),
            ("tRUE", string("tRUE")),
            ("nUll", string("nUll")),
            ("yes", string("yes")),
            ("+-5", string("+-5")),
            ("++1", string("++1")),
            ("0x-1", string("0x-1")),
            ("0o+7", string("0o+7")),
            ("0x", string("0x")),
            ("0o8", string("0o8")),
            ("-0x1", string("-0x1")),
            ("1_0", string("1_0")),
            (".", string(".")),
            ("1e", string("1e")),
            ("+.nan", string("+.nan")),
            (".iNf", string(".iNf")),
            ("infinity1", string("infinity1")),
            ("'True'", string("True")),
            ("!!str", string("")),
            ("!!str Null", string("Null")),
        ];
        for (text, expected) in cases {
            let node = yaml_to_node(&format!("k: {text}\n")).unwrap();
            assert_eq!(leaf(&node, "k"), expected, "{text:?}");
        }
        for text in [
            "!!int 1.5",
            "!!bool yes",
            "!!null 0",
            "!!float x",
            "!!map x",
        ] {
            assert_eq!(yaml_to_node(&format!("k: {text}\n")), None, "{text:?}");
        }
    }

    #[test]
    fn a_block_scalar_that_ends_the_text_holds_no_line_break_of_its_own() {
        for (text, expected) in [
            ("|\n  a", "a"),
            ("|\n  a\n", "a\n"),
            ("|\n  a\r\n  b", "a\nb"),
            ("|+\n  a", "a"),
            ("|+\n  a\n\n  ", "a\n\n"),
            ("|-\n  a", "a"),
            (">\n  a\n  b", "a b"),
            ("|\n  a\n   ", "a\n "),
            ("|\n  a\n ", "a\n"),
            ("|\n  | # c", "| # c"),
            ("|", ""),
            ("|\n", ""),
            ("|\n\n", ""),
            ("|+", ""),
            ("|+\n", ""),
            ("|+ # c +\n  \n\n", "\n\n"),
            (">2 # +\n\n", ""),
            ("|\n  a\n# c", "a\n"),
            ("|\r  a", "a"),
            ("|+\r  a\r\r  ", "a\n\n"),
            ("|+\r\n\r\n  ", "\n"),
            ("|+\r\r  ", "\n"),
            ("|\r\r  a\r  ", "\na\n"),
            ("|+\r\n\r\n   a\r\n   ", "\na\n"),
            ("|\n  a\n  ", "a\n"),
            ("|\n\n  a\n  ", "\na\n"),
            ("|2\n    a\n   ", "  a\n "),
            ("|2\n    a\n  ", "  a\n"),
            ("|2\n    \n  ", "  \n"),
            ("|2\n    \n   ", "  \n "),
            ("|2\n    ", "  "),
            ("|2+\r\n    \r\n ", "  \n"),
            (">2\r   \r ", " \n"),
        ] {
            for before in ["k: ", "\u{e9}:\n- ", "k: &a#| # c\n  !!str "] {
                let node = yaml_to_node(&format!("{before}{text}")).unwrap();
                let value = match node.as_map().unwrap().values().next().unwrap() {
                    Node::Array(items) => items[0].clone(),
                    value => value.clone(),
                };
                let expected = Node::Leaf(YamlLeaf::String(expected.to_string()));
                assert_eq!(value, expected, "{before:?} {text:?}");
            }
        }
    }

    #[rstest]
    #[case::another_handle("%TAG !e! tag:e:")]
    #[case::the_version("%YAML 1.2")]
    fn a_tag_handle_outlasts_the_next_directive(#[case] next: &str) {
        let text = format!("%TAG !y! tag:yaml.org,2002:\n{next}\n---\na: !y!int 3\n");
        let node = yaml_to_node(&text).unwrap();
        assert_eq!(leaf(&node, "a"), YamlLeaf::Int(3));
    }

    #[rstest]
    #[case::nul_in_text("a: b\0c\n", "line 1, column 5")]
    #[case::nul_before_a_key("a: 1\n\0b: 2\n", "line 2, column 1")]
    #[case::byte_order_mark_in_text("a: x\u{feff}y\n", "line 1, column 5")]
    #[case::byte_order_mark_in_a_comment("a: x # \u{feff}\n", "line 1, column 8")]
    #[case::byte_order_mark_between_keys("a: x\n\u{feff}b: y\n", "line 2, column 1")]
    #[case::tag_handle_declared_twice("%TAG !e! a:\n%TAG !e! a:\n---\na: 1\n", "line 2, column 1")]
    #[case::surrogate_pair("a: \"\\ud83d\\ude00\"\n", "line 1, column 4")]
    #[case::bracket_at_its_keys_indentation("a: [\n  \"b\"\n]\n", "line 3, column 1")]
    fn text_the_parser_does_not_take_is_refused(#[case] text: &str, #[case] place: &str) {
        let refusal = Yaml::parse(text.as_bytes()).unwrap_err();
        let ParseFailure::Syntax(detail) = refusal else {
            panic!("got {refusal:?}");
        };
        assert!(detail.starts_with(&format!("{place}: ")), "{detail}");
    }

    #[test]
    fn aliases_may_make_many_small_values() {
        let ten_of = |item: &str| [item; 10].join(", ");
        let mut text = format!("l0: &l0 [{}]\n", ten_of("x"));
        for level in 1..=4 {
            let aliases = ten_of(&format!("*l{}", level - 1));
            text.push_str(&format!("l{level}: &l{level} [{aliases}]\n"));
        }
        text.push_str("more: [*l4 , *l4 ]\n");
        assert!(Yaml::parse(text.as_bytes()).is_ok());
    }

    #[test]
    fn an_integer_literal_is_checked_against_the_i64_range() {
        for (text, outside) in [
            ("9223372036854775807", false),
            ("9223372036854775808", true),
            ("+9223372036854775808", true),
            ("-9223372036854775808", false),
            ("-9223372036854775809", true),
            ("0x7fffffffffffffff", false),
            ("0x8000000000000000", true),
            ("0o777777777777777777777", false),
            ("0o1000000000000000000000", true),
            ("99999999999999999999.0", false),
            ("1e30", false),
            ("0x", false),
            ("-", false),
            ("", false),
            ("99999999999999999999a", false),
            ("0o99999999999999999999999", false),
        ] {
            assert_eq!(
                matches!(core_integer(text), Some(Err(_))),
                outside,
                "{text:?}"
            );
        }
    }

    #[test]
    fn an_integer_outside_i64_is_refused_naming_where_it_is() {
        let refusal = Yaml::parse(b"a:\n  b: [1, 99999999999999999999]\n").unwrap_err();
        let ParseFailure::IntegerOutOfRange { path } = refusal else {
            panic!("got {refusal:?}");
        };
        assert_eq!(path.render(Yaml::KIND.path_sep()), "a.b[1]");
        for text in [
            "k: 0xffffffffffffffffff\n",
            "k: !!int 99999999999999999999\n",
        ] {
            assert!(
                matches!(
                    Yaml::parse(text.as_bytes()),
                    Err(ParseFailure::IntegerOutOfRange { .. })
                ),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_large_number_that_is_no_integer_literal_reads_as_before() {
        let node =
            yaml_to_node("q: \"99999999999999999999\"\nt: !!str 99999999999999999999\nf: 1e30\n")
                .unwrap();
        let big = "99999999999999999999".to_string();
        assert_eq!(leaf(&node, "q"), YamlLeaf::String(big.clone()));
        assert_eq!(leaf(&node, "t"), YamlLeaf::String(big));
        assert_eq!(leaf(&node, "f"), YamlLeaf::Float(CanonicalF64(1e30)));
    }

    #[test]
    fn a_key_written_twice_keeps_the_place_of_its_last_entry() {
        let node = yaml_to_node("a: 1\nb: 2\n\"a\": 3\n").unwrap();
        let keys: Vec<&String> = node.as_map().unwrap().keys().collect();
        assert_eq!(keys, ["b", "a"]);
        assert_eq!(leaf(&node, "a"), YamlLeaf::Int(3));
        for overridden in ["!foo 1", "99999999999999999999"] {
            let node = yaml_to_node(&format!("a: {overridden}\n\"a\": 2\n"));
            assert_eq!(node, yaml_to_node("a: 2\n"), "{overridden:?}");
        }
    }

    // Taking each overridden entry out of the mapping moves every later one.
    #[test]
    fn reading_many_keys_written_twice_scales() {
        const KEYS: usize = 100_000;
        let keys = |quote: &str| -> String {
            let line = |i| format!("{quote}k{i}{quote}: {i}\n");
            (0..KEYS).map(line).collect()
        };
        let text = keys("") + &keys("\"");
        let read = within_a_minute(move || yaml_to_node(&text));
        assert_eq!(read, yaml_to_node(&keys("")));
    }

    #[test]
    fn a_scalar_key_is_read_as_its_canonical_string() {
        let node =
            yaml_to_node("1: a\n0x10: b\ntrue: c\n1.50: d\n-0.0: e\n.inf: f\n-.Inf: g\n").unwrap();
        let keys: Vec<&String> = node.as_map().unwrap().keys().collect();
        assert_eq!(keys, ["1", "16", "true", "1.5", "-0.0", ".inf", "-.inf"]);
        let node = yaml_to_node(
            "07: a\n00: b\n.5: c\n-1.5: d\n1.5e+3: e\n!!float 1e3: f\n1.0e+300: g\n.NaN: h\n",
        )
        .unwrap();
        let keys: Vec<&String> = node.as_map().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["7", "0", "0.5", "-1.5", "1500.0", "1000.0", "1e+300", ".nan"]
        );
    }

    #[test]
    fn a_null_or_collection_key_or_one_key_written_two_ways_is_refused() {
        for (text, what) in [
            ("~: a\n", "a null mapping key"),
            ("null: a\n", "a null mapping key"),
            (": a\n", "a null mapping key"),
            (
                "? [a]\n: b\n",
                "a mapping key that is a mapping or sequence",
            ),
            ("{a: 1}: b\n", "a mapping key that is a mapping or sequence"),
            (
                "200: a\n\"200\": b\n",
                "a mapping key written twice, not both times as a string",
            ),
            (
                "\"200\": a\n200: b\n",
                "a mapping key written twice, not both times as a string",
            ),
            (
                "0x10: a\n16: b\n",
                "a mapping key written twice, not both times as a string",
            ),
            ("1: a\n1.0: b\n", TWICE),
            ("0.0: a\n-0.0: b\n", TWICE),
            (".nan: a\n.NaN: b\n", TWICE),
            ("0o17: a\n", "a number key YAML 1.1 reads as another key"),
            ("017: a\n", "a number key YAML 1.1 reads as another key"),
            ("1e3: a\n", "a number key YAML 1.1 reads as another key"),
            ("1.5e3: a\n", "a number key YAML 1.1 reads as another key"),
            ("-.5: a\n", "a number key YAML 1.1 reads as another key"),
            ("010: a\n", "a number key YAML 1.1 reads as another key"),
            ("08: a\n", "a number key YAML 1.1 reads as another key"),
            (
                "!!int 017: a\n",
                "a number key YAML 1.1 reads as another key",
            ),
            (
                "-9223372036854775808: a\n-9223372036854775808.0: b\n",
                TWICE,
            ),
            ("!foo x: a\n", "a tagged mapping key"),
            (
                "true: a\n\"true\": b\n",
                "a mapping key written twice, not both times as a string",
            ),
        ] {
            let refusal = Yaml::parse(text.as_bytes()).unwrap_err();
            assert!(
                matches!(refusal, ParseFailure::Unsupported(got) if got == what),
                "{text:?}: {refusal:?}"
            );
        }
    }

    #[test]
    fn an_integer_key_outside_i64_is_refused_naming_it() {
        let refusal = Yaml::parse(b"m:\n  99999999999999999999: a\n").unwrap_err();
        let ParseFailure::IntegerOutOfRange { path } = refusal else {
            panic!("got {refusal:?}");
        };
        assert_eq!(path.render(Yaml::KIND.path_sep()), "m.99999999999999999999");
    }

    #[test]
    fn a_key_is_read_alone_as_the_document_reads_it() {
        assert_eq!(read_key("200"), Some(("200".to_string(), KeyKind::Int)));
        assert_eq!(read_key("0x10"), Some(("16".to_string(), KeyKind::Int)));
        assert_eq!(read_key("1.50"), Some(("1.5".to_string(), KeyKind::Float)));
        assert_eq!(read_key("true"), Some(("true".to_string(), KeyKind::Bool)));
        assert_eq!(
            read_key("\"200\""),
            Some(("200".to_string(), KeyKind::String))
        );
        assert_eq!(read_key("a"), Some(("a".to_string(), KeyKind::String)));
        assert_eq!(read_key("~"), None);
        assert_eq!(read_key("[a]"), None);
        assert_eq!(read_key("99999999999999999999"), None);
        assert_eq!(read_key("a: b"), None);
    }

    #[test]
    fn from_yaml_refuses_custom_tag() {
        assert!(yaml_to_node("a: !mytag 1\n").is_none());
    }

    #[test]
    fn an_alias_inside_the_value_it_names_is_refused() {
        for text in [
            "b: &y\n  a: *y\n",
            "b: &y\n  - [*y]\n",
            "b: &y {*y : 1, c: 2}\n",
            "b: &y {a: *y, 'a': 1}\n",
        ] {
            let failure = Yaml::parse(text.as_bytes()).unwrap_err();
            assert!(
                matches!(
                    failure,
                    ParseFailure::Unsupported("an alias inside the value it names")
                ),
                "{text:?}: {failure:?}"
            );
        }
    }

    #[test]
    fn alias_is_resolved_to_its_value() {
        let node = yaml_to_node("a: &x 1\nb: *x\n").unwrap();
        assert_eq!(leaf(&node, "a"), YamlLeaf::Int(1));
        assert_eq!(leaf(&node, "b"), YamlLeaf::Int(1));
    }

    /// A document whose shared values are copied to exactly
    /// `MAX_EXPANDED_BYTES` plus `over`: an anchored sequence holding a
    /// 1024-byte scalar, aliased to fill most of the budget, and an anchored
    /// scalar that tops it up. Each anchor and each alias copies its node once:
    /// the sequence at `EXPANDED_VALUE_COST` for itself and for its scalar,
    /// plus the scalar's length, and the scalar at its length alone.
    fn expanding_to_the_budget_plus(over: u64) -> String {
        let anchored = 1024;
        let copy = 2 * EXPANDED_VALUE_COST + anchored;
        let aliases = (MAX_EXPANDED_BYTES - copy) / copy;
        let top_up = (MAX_EXPANDED_BYTES - copy) % copy + over;
        format!(
            "a: &a [{}]\nb: [{}]\nc: &c {}\n",
            "x".repeat(anchored as usize),
            vec!["*a"; aliases as usize].join(", "),
            "y".repeat(top_up as usize)
        )
    }

    #[test]
    fn copies_held_when_the_text_breaks_off_are_counted() {
        // 256 nested sequences, each keeping the handle `tag:` plus the prefix,
        // and the suffix `x`: 256 * 1 MiB is exactly the budget.
        let breaking_off = |prefix_len: usize| {
            let mut text = format!("%TAG !e! tag:{}\n---\na:\n", "p".repeat(prefix_len));
            for level in 1..=256 {
                text.push_str(&format!("{}- !e!x\n", "  ".repeat(level)));
            }
            text.push_str(&format!("{}- \"unterminated\n", "  ".repeat(257)));
            text
        };
        assert!(check_expansion(&breaking_off(1_048_571)).is_ok());
        assert!(matches!(
            check_expansion(&breaking_off(1_048_572)),
            Err(ParseFailure::TooLarge)
        ));
    }

    #[test]
    fn a_reused_scalar_costs_only_its_text() {
        let aliases = vec!["*a"; 800_000].join(", ");
        let text = format!("a: &a {}\nb: [{aliases}]\n", "x".repeat(200));
        assert!(check_expansion(&text).is_ok());
    }

    #[test]
    fn a_large_document_that_shares_nothing_is_read() {
        let text = format!("a: [{}]\n", vec!["x"; 1_100_000].join(", "));
        assert!(check_expansion(&text).is_ok());
    }

    #[test]
    fn expansion_up_to_the_budget_is_read() {
        assert!(check_expansion(&expanding_to_the_budget_plus(0)).is_ok());
        assert!(matches!(
            check_expansion(&expanding_to_the_budget_plus(1)),
            Err(ParseFailure::TooLarge)
        ));
    }

    #[test]
    fn an_alias_counts_as_large_as_what_it_names_at_every_level() {
        let mut text = String::from("l0: &l0 [x, x, x, x, x, x, x, x, x, x]\n");
        for level in 1..=5 {
            let aliases = vec![format!("*l{}", level - 1); 10].join(", ");
            text.push_str(&format!("l{level}: &l{level} [{aliases}]\n"));
        }
        assert!(text.len() < 400);
        assert!(matches!(
            Yaml::parse(text.as_bytes()),
            Err(ParseFailure::TooLarge)
        ));
    }

    /// 300 block sequences nested inside each other around one flow sequence
    /// of 4000 values: about 1 MB expanded, copied once more for each anchored
    /// level around it.
    fn nested_wrappers(anchored: bool) -> String {
        let mut text = String::new();
        for level in 0..300 {
            let anchor = if anchored {
                format!(" &a{level}")
            } else {
                String::new()
            };
            text.push_str(&format!("{}-{anchor}\n", "  ".repeat(level)));
        }
        let payload = vec!["x"; 4000].join(", ");
        text.push_str(&format!("{}- [{payload}]\n", "  ".repeat(300)));
        text
    }

    #[test]
    fn an_anchored_node_counts_for_the_copy_the_loader_keeps() {
        assert!(check_expansion(&nested_wrappers(false)).is_ok());
        assert!(matches!(
            check_expansion(&nested_wrappers(true)),
            Err(ParseFailure::TooLarge)
        ));
    }

    #[test]
    fn a_tag_counts_for_every_copy_of_its_node() {
        let tagged = |tag: &str| {
            let aliases = vec!["*a"; 3000].join(", ");
            format!("a: &a {tag}[]\nb: [{aliases}]\n")
        };
        assert!(check_expansion(&tagged("")).is_ok());
        assert!(matches!(
            check_expansion(&tagged(&format!("!{} ", "t".repeat(100_000)))),
            Err(ParseFailure::TooLarge)
        ));
    }

    #[test]
    fn a_core_tag_on_a_reused_scalar_counts_for_every_copy() {
        let tagged = |tag: &str| {
            let aliases = vec!["*a"; 3000].join(", ");
            format!("a: &a {tag}x\nb: [{aliases}]\n")
        };
        assert!(check_expansion(&tagged("")).is_ok());
        assert!(matches!(
            check_expansion(&tagged(&format!("!!{} ", "s".repeat(100_000)))),
            Err(ParseFailure::TooLarge)
        ));
    }

    #[test]
    fn a_tag_prefix_written_once_counts_for_every_node_it_tags() {
        // Each of the 4096 nodes keeps the handle `tag:` plus the prefix, and
        // the suffix `x`: 4096 * 65536 bytes is exactly the budget.
        let tagged = |prefix_len: usize| {
            let nodes = vec!["!e!x a"; 4096].join(", ");
            format!(
                "%TAG !e! tag:{}\n---\na: [{nodes}]\n",
                "p".repeat(prefix_len)
            )
        };
        assert!(check_expansion(&tagged(65_531)).is_ok());
        assert!(matches!(
            check_expansion(&tagged(65_532)),
            Err(ParseFailure::TooLarge)
        ));
    }

    #[test]
    fn multi_document_stream_is_rejected() {
        assert!(yaml_to_node("---\na: 1\n---\nb: 2\n").is_none());
    }

    #[test]
    fn a_document_with_no_node_is_an_empty_map() {
        assert_eq!(yaml_to_node("# c\n"), Some(Node::empty_map()));
        assert_eq!(yaml_to_node("---\n"), Some(Node::empty_map()));
        assert_eq!(yaml_to_node(" \n"), None);
    }

    #[test]
    fn bare_null_document_is_not_a_map() {
        assert_eq!(yaml_to_node("null\n"), Some(Node::Leaf(YamlLeaf::Null)));
    }

    #[test]
    fn every_nan_is_one_value() {
        // A sound `Eq` needs NaN to equal itself, and set-union's `HashSet` needs
        // equal values to hash alike, whatever the NaN's sign or payload bits.
        use std::hash::{DefaultHasher, Hasher};
        let hash = |leaf: &YamlLeaf| {
            let mut hasher = DefaultHasher::new();
            leaf.hash(&mut hasher);
            hasher.finish()
        };
        let nan = YamlLeaf::Float(CanonicalF64(f64::NAN));
        for other in [-f64::NAN, f64::from_bits(0x7ff8_0000_0000_0001)] {
            let other = YamlLeaf::Float(CanonicalF64(other));
            assert_eq!(nan, other);
            assert_eq!(hash(&nan), hash(&other));
        }
        // ... without making anything else equal.
        assert_ne!(nan, YamlLeaf::Float(CanonicalF64(0.0)));
        assert_ne!(
            YamlLeaf::Float(CanonicalF64(1.0)),
            YamlLeaf::Float(CanonicalF64(2.0))
        );
    }

    fn float_document(value: f64) -> Node<YamlLeaf> {
        Node::Map(IndexMap::from([(
            "a".to_string(),
            Node::Leaf(YamlLeaf::Float(CanonicalF64(value))),
        )]))
    }

    /// What `value` reads back as once emitted canonically, with the text emitted.
    fn float_round_trip(value: f64) -> (String, Option<YamlLeaf>) {
        let text = write_canonical(&float_document(value)).unwrap();
        let back = yaml_to_node(&text).map(|node| leaf(&node, "a"));
        (text, back)
    }

    /// Whether `text` is a YAML 1.1 float (a `.` required, an exponent signed) in
    /// the narrower shape `yaml_float` emits. Not a general validator: it also
    /// rejects valid 1.1 floats such as `+1.0`, `1.0E+5` or `.5`.
    fn is_a_yaml_1_1_float(text: &str) -> bool {
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let unsigned = text.strip_prefix('-').unwrap_or(text);
        let (mantissa, exponent) = match unsigned.split_once('e') {
            Some((mantissa, exponent)) => (mantissa, Some(exponent)),
            None => (unsigned, None),
        };
        let Some((whole, fraction)) = mantissa.split_once('.') else {
            return false;
        };
        let signed_exponent =
            exponent.is_none_or(|e| e.strip_prefix(['+', '-']).is_some_and(digits));
        digits(whole) && (fraction.is_empty() || digits(fraction)) && signed_exponent
    }

    fn assert_float_round_trips(value: f64) {
        match float_round_trip(value) {
            (text, Some(YamlLeaf::Float(CanonicalF64(back)))) => {
                assert_eq!(
                    back.to_bits(),
                    value.to_bits(),
                    "{value:?} was emitted as {text:?}"
                );
                let spelled = text.trim_start_matches("a: ").trim_end();
                assert!(
                    !value.is_finite() || is_a_yaml_1_1_float(spelled),
                    "{value:?} was emitted as {text:?}, not a YAML 1.1 float"
                );
            }
            (text, other) => panic!("{value:?} was emitted as {text:?} and read back as {other:?}"),
        }
    }

    #[test]
    fn a_float_is_spelled_as_a_float() {
        let node = Node::Map(IndexMap::from(
            [
                ("one", 1.0),
                ("negative_zero", -0.0),
                ("big", 1e300),
                ("small", 1.5e-7),
                ("tiny", 1e-7),
                ("positive_infinity", f64::INFINITY),
                ("negative_infinity", f64::NEG_INFINITY),
                ("not_a_number", f64::NAN),
            ]
            .map(|(key, value)| {
                (
                    key.to_string(),
                    Node::Leaf(YamlLeaf::Float(CanonicalF64(value))),
                )
            }),
        ));
        assert_eq!(
            write_canonical(&node).unwrap(),
            "one: 1.0\nnegative_zero: -0.0\nbig: 1.0e+300\nsmall: 1.5e-7\ntiny: 1.0e-7\n\
             positive_infinity: .inf\nnegative_infinity: -.inf\nnot_a_number: .nan\n"
        );
    }

    #[test]
    fn a_float_reads_back_as_the_same_float() {
        for value in [
            0.0,
            -0.0,
            1.0,
            -1.0,
            2.5,
            0.1,
            1e15,
            1e16,
            1e21,
            -1e-300,
            5e-324,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_float_round_trips(value);
        }
        let (text, back) = float_round_trip(f64::NAN);
        assert!(
            matches!(back, Some(YamlLeaf::Float(CanonicalF64(f))) if f.is_nan()),
            "NaN was emitted as {text:?} and read back as {back:?}"
        );
    }

    /// The same over random bit patterns across the whole `f64` range. These
    /// almost never have a single significant digit, so the dot rule is covered
    /// by the decimal grid below instead. Deterministic, so a failure reproduces.
    #[test]
    fn a_float_reads_back_as_the_same_float_across_the_range() {
        // xorshift64*, so the sample is fixed without pulling in an rng crate.
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut sampled = 0;
        while sampled < 20_000 {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            let value = f64::from_bits(state.wrapping_mul(0x2545_F491_4F6C_DD1D));
            if value.is_nan() {
                continue;
            }
            assert_float_round_trips(value);
            sampled += 1;
        }
    }

    /// Every one-digit mantissa at every decimal exponent: the shapes ryu writes
    /// without a `.`, and its switch between plain and exponent notation.
    #[test]
    fn a_one_digit_float_reads_back_as_the_same_float_at_every_exponent() {
        let mut checked = 0;
        for exponent in -324..=308 {
            for digit in 1..=9 {
                let value: f64 = format!("{digit}e{exponent}").parse().unwrap();
                if value.is_finite() && value != 0.0 {
                    assert_float_round_trips(value);
                    assert_float_round_trips(-value);
                    checked += 1;
                }
            }
        }
        assert!(checked > 5_000, "only {checked} values checked");
    }
}
