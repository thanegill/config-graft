//! Apple plist codec, leaf type, and I/O. Reads accept XML or binary; writes keep
//! the target's own encoding by default, or whichever `--plist-format` names.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;
use std::io::Cursor;
use std::time::{Duration, SystemTime};

use indexmap::IndexMap;

use super::{
    is_blank, Format, FormatKind, Normalization, Normalized, ParseFailure, PlistFormat, Rewrites,
    BYTE_ORDER_MARK, EXPANDED_VALUE_COST, MAX_EXPANDED_BYTES,
};
use crate::error::Error;
use crate::reconcile::Pairing;
use crate::render::{quote, render_f64};
use crate::value::{CanonicalF64, Leaf, Node};
use crate::warning::{DiagnosticPath, Step, Warning, WarningKind, NAMED};

/// Apple plist codec.
pub struct Plist;

/// A plist leaf value. Plist has no null, but carries the exotic `Date`/`Data`/
/// `Uid` scalars that ride through the engine as opaque leaves.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum PlistLeaf {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(CanonicalF64),
    String(String),
    Date(plist::Date),
    Data(Vec<u8>),
    Uid(u64),
}

// Not derived: `plist::Date`'s own `Debug` goes through `to_xml_format`, which
// panics outside years 0..=9999.
impl std::fmt::Debug for PlistLeaf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlistLeaf::Bool(b) => write!(f, "Bool({b:?})"),
            PlistLeaf::Int(i) => write!(f, "Int({i:?})"),
            PlistLeaf::Uint(u) => write!(f, "Uint({u:?})"),
            PlistLeaf::Float(x) => write!(f, "Float({x:?})"),
            PlistLeaf::String(s) => write!(f, "String({s:?})"),
            PlistLeaf::Date(d) => write!(f, "Date({})", RenderedDate(*d)),
            PlistLeaf::Data(bytes) => write!(f, "Data({} bytes)", bytes.len()),
            PlistLeaf::Uid(u) => write!(f, "Uid({u:?})"),
        }
    }
}

impl fmt::Display for PlistLeaf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlistLeaf::Bool(b) => write!(f, "{b}"),
            PlistLeaf::Int(i) => write!(f, "{i}"),
            PlistLeaf::Uint(u) => write!(f, "{u}"),
            PlistLeaf::Float(v) => f.write_str(&render_f64(v.0)),
            PlistLeaf::String(s) => f.write_str(&quote(s)),
            PlistLeaf::Date(d) => write!(f, "<date {}>", RenderedDate(*d)),
            PlistLeaf::Data(bytes) => write!(f, "<data {} bytes>", bytes.len()),
            PlistLeaf::Uid(u) => write!(f, "<uid {u}>"),
        }
    }
}

impl Leaf for PlistLeaf {}

impl Plist {
    /// Refuses only a `plist::Value` variant added after plist 1.11.0.
    fn decode(value: &plist::Value) -> Result<Node<PlistLeaf>, ParseFailure> {
        Ok(match value {
            plist::Value::Dictionary(d) => {
                let mut map = IndexMap::with_capacity(d.len());
                for (k, v) in d {
                    map.insert(k.clone(), Plist::decode(v)?);
                }
                Node::Map(map)
            }
            plist::Value::Array(a) => {
                Node::Array(a.iter().map(Plist::decode).collect::<Result<_, _>>()?)
            }
            plist::Value::Boolean(b) => Node::Leaf(PlistLeaf::Bool(*b)),
            plist::Value::Integer(i) => Node::Leaf(match (i.as_signed(), i.as_unsigned()) {
                (Some(s), _) => PlistLeaf::Int(s),
                (None, Some(u)) => PlistLeaf::Uint(u),
                (None, None) => unreachable!("plist integer is neither i64 nor u64"),
            }),
            plist::Value::Real(f) => Node::Leaf(PlistLeaf::Float(CanonicalF64(*f))),
            plist::Value::String(s) => Node::Leaf(PlistLeaf::String(s.clone())),
            plist::Value::Date(d) => Node::Leaf(PlistLeaf::Date(*d)),
            plist::Value::Data(bytes) => Node::Leaf(PlistLeaf::Data(bytes.clone())),
            plist::Value::Uid(u) => Node::Leaf(PlistLeaf::Uid(u.get())),
            // `plist::Value` is `#[non_exhaustive]`. A variant a future crate adds
            // has no leaf to carry it; writing it back as any other type would
            // replace the app's value.
            _ => return Err(ParseFailure::Unsupported("a value of an unknown type")),
        })
    }

    fn encode(node: &Node<PlistLeaf>) -> plist::Value {
        match node {
            Node::Map(m) => {
                let mut dict = plist::Dictionary::new();
                for (k, v) in m {
                    dict.insert(k.clone(), Plist::encode(v));
                }
                plist::Value::Dictionary(dict)
            }
            Node::Array(a) => plist::Value::Array(a.iter().map(Plist::encode).collect()),
            Node::Leaf(l) => l.into(),
        }
    }
}

/// `text` from each `<` and `&` on that is markup: outside comments, processing
/// instructions and CDATA sections, and up to the first of those that never ends.
fn markup(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || loop {
        let found = &rest[rest.find(['<', '&'])?..];
        let aside = [("<!--", "-->"), ("<?", "?>"), ("<![CDATA[", "]]>")]
            .into_iter()
            .find_map(|(open, close)| Some((found.strip_prefix(open)?, close)));
        let Some((aside, close)) = aside else {
            rest = &found[1..];
            return Some(found);
        };
        rest = &aside[aside.find(close)? + close.len()..];
    })
}

/// What is unsupported about an OpenStep plist holding a `<...>` value: data, or a
/// number, boolean or date as GNUstep writes one.
const OPENSTEP_DATA: &str = "binary data (or another `<...>` value) in an old-style \
     (OpenStep) plist, which a rewrite would turn into text; convert the file to XML or \
     binary first, on macOS with `plutil -convert xml1 FILE`";

/// What an OpenStep plist may hold next.
#[derive(Clone, Copy, PartialEq)]
enum Expected {
    Key,
    KeyEnd,
    Value,
    /// A value, or the end of the array.
    Element,
    ValueEnd,
    Nothing,
}

impl Expected {
    /// What comes after `token`, a separator, a bracket or the quote of a word, in the
    /// innermost of the `open` brackets, which it updates. `None` where the format has no
    /// such token. The last value of a dictionary may lack its `;`.
    fn after(self, token: u8, open: &mut Vec<u8>) -> Option<Expected> {
        use Expected::{Element, Key, KeyEnd, Nothing, Value, ValueEnd};
        let innermost = open.last().copied();
        Some(match (self, token) {
            (Value | Element, b'{' | b'(') => {
                open.push(token);
                if token == b'{' {
                    Key
                } else {
                    Element
                }
            }
            (Key | ValueEnd, b'}') | (Element | ValueEnd, b')') => {
                let opening = if token == b'}' { b'{' } else { b'(' };
                open.pop().filter(|open| *open == opening)?;
                if open.is_empty() {
                    Nothing
                } else {
                    ValueEnd
                }
            }
            (Key, b'"') => KeyEnd,
            (KeyEnd, b'=') => Value,
            (Value | Element, b'"') => ValueEnd,
            (KeyEnd, b';') => Key,
            (ValueEnd, b';') if innermost == Some(b'{') => Key,
            (ValueEnd, b',') if innermost == Some(b'(') => Element,
            _ => return None,
        })
    }
}

/// `bytes`, an OpenStep plist, written so that the `plist` reader takes it as macOS
/// does. That reader can miss the end of a comment, at a second `*` beside either end
/// (`/** a **/`) or a carriage return alone, and then drops what follows without an
/// error, so each comment becomes a space. It makes an integer of a bare word that
/// looks like one (755 of `0755`), where the format has only strings, so each bare word
/// is quoted. A key without a value (`{ a; }`) is its own value, where the reader takes
/// the next key for it, so it is written out. It also fails on text of fewer than 8
/// bytes (`{}`), so what is shorter ends in spaces. What does not open with a dictionary
/// is left to be refused.
///
/// The reader passes over separators without a look at them, and so reads other values
/// than are there from a file that lacks one, or from JSON (`{"a":1}` holds `:1`), so
/// text the format does not allow is refused. So is a `<...>` value, which the reader
/// takes for text.
fn openstep_as_macos_reads_it(bytes: &[u8]) -> Result<Cow<'_, [u8]>, ParseFailure> {
    let mut text = Vec::with_capacity(bytes.len());
    let mut open = Vec::new();
    let mut expected = Expected::Value;
    let mut key: Cow<'_, [u8]> = Cow::Borrowed(b"");
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let rest = &bytes[at..];
        let as_it_is = |len: usize| (len, Cow::Borrowed(&rest[..len]));
        let (len, written) = match byte {
            b' ' | b'\t' | b'\r' | b'\n' => as_it_is(1),
            b'/' if rest.starts_with(b"//") => (line_len(rest), Cow::Borrowed(&b" "[..])),
            b'/' if rest.starts_with(b"/*") => {
                let end = rest[2..].windows(2).position(|end| end == b"*/");
                let end = end.ok_or_else(|| ParseFailure::syntax("a comment does not end"))?;
                (end + 4, Cow::Borrowed(&b" "[..]))
            }
            b'{' => as_it_is(1),
            _ if open.is_empty() && expected == Expected::Value => {
                return Ok(Cow::Borrowed(bytes));
            }
            b'}' | b'(' | b')' | b',' | b'=' | b';' => as_it_is(1),
            b'"' | b'\'' => as_it_is(quoted_len(rest)),
            b'<' => return Err(ParseFailure::Unsupported(OPENSTEP_DATA)),
            _ => {
                let ends = |byte: &u8| b" \t\r\n{}(),;=".contains(byte);
                let word = &rest[..rest.iter().position(ends).unwrap_or(rest.len())];
                let mut quoted = vec![b'"'];
                for &byte in word {
                    if matches!(byte, b'"' | b'\\') {
                        quoted.push(b'\\');
                    }
                    quoted.push(byte);
                }
                quoted.push(b'"');
                (word.len(), Cow::Owned(quoted))
            }
        };
        let token = match written[0] {
            b'\'' => b'"',
            token => token,
        };
        if !token.is_ascii_whitespace() {
            if (expected, token) == (Expected::KeyEnd, b';') {
                text.push(b'=');
                text.extend_from_slice(&key);
            }
            let next = expected.after(token, &mut open).ok_or_else(|| {
                let before = String::from_utf8_lossy(&bytes[..at]);
                let message = "not expected here in an old-style (OpenStep) plist";
                ParseFailure::syntax_at(&before, before.len(), message)
            })?;
            if expected == Expected::Key {
                key = written.clone();
            }
            expected = next;
        }
        text.extend_from_slice(&written);
        at += len;
    }
    text.resize(text.len().max(8), b' ');
    Ok(Cow::Owned(text))
}

/// How long the line is that `text` opens with, without its end.
fn line_len(text: &[u8]) -> usize {
    text.iter()
        .position(|byte| b"\r\n".contains(byte))
        .unwrap_or(text.len())
}

/// How long the OpenStep string is that `text` opens with, its quotes included, or
/// all of `text` where it does not end.
fn quoted_len(text: &[u8]) -> usize {
    let mut at = 1;
    while let Some(&byte) = text.get(at) {
        at += if byte == b'\\' { 2 } else { 1 };
        if byte == text[0] {
            return at;
        }
    }
    text.len()
}

/// Where in an XML document an element first holds a reference to an entity other than
/// XML's five. The `plist` reader drops one from a string without an error, and only a
/// DTD could say what it stands for. A DOCTYPE, ahead of the first element, can hold an
/// `&` in its DTD's URL.
fn undefined_entity(text: &str) -> Option<usize> {
    markup(text)
        .skip_while(|markup| markup.starts_with('&') || markup.starts_with("<!"))
        .find(|markup| {
            let Some(reference) = markup.strip_prefix('&') else {
                return false;
            };
            let end = reference.find([';', '&', '<']).unwrap_or(reference.len());
            let (name, after) = reference.split_at(end);
            let defined =
                name.starts_with('#') || ["amp", "lt", "gt", "quot", "apos"].contains(&name);
            !defined && after.starts_with(';')
        })
        .map(|markup| text.len() - markup.len())
}

/// Whether an XML document that opens a `<plist>` element closes it too. Called
/// only on a document plist's reader accepted. The reader skips that element's
/// tags at both ends, so a file cut off after its root value, as an app caught
/// mid-save leaves it, reads as complete; macOS's own parser refuses it as an
/// unexpected end of file. A document that opens with another element (a bare
/// `<dict>`) has none to close. The reader allows no element after the root value,
/// so a `</plist>` anywhere is the close.
fn closes_its_plist_element(text: &str) -> bool {
    let mut tags = markup(text).filter(|tag| tag.starts_with('<') && !tag.starts_with("<!"));
    let opens = tags
        .next()
        .and_then(|tag| tag.strip_prefix("<plist"))
        .is_some_and(|rest| {
            rest.starts_with(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace())
        });
    !opens
        || tags.any(|tag| {
            tag.strip_prefix("</plist")
                .is_some_and(|rest| rest.trim_ascii_start().starts_with('>'))
        })
}

/// Whether the `plist` reader takes `bytes` for XML: neither binary nor, as
/// OpenStep text is, opening with anything but whitespace ahead of its first `<`.
fn reads_as_xml(bytes: &[u8]) -> bool {
    let first_tag = bytes.iter().position(|&byte| byte == b'<');
    let before = String::from_utf8_lossy(&bytes[..first_tag.unwrap_or(0)]);
    let before = before.trim_start_matches(BYTE_ORDER_MARK);
    !bytes.starts_with(b"bplist00") && first_tag.is_some() && before.trim().is_empty()
}

/// The parts of a binary plist the expansion check reads: the trailer's fields,
/// and the object table they locate, which ends at `body_len`, where the trailer
/// starts.
struct ObjectTable<'a> {
    bytes: &'a [u8],
    body_len: usize,
    offset_size: usize,
    ref_size: usize,
    objects: usize,
    root: usize,
    offsets_at: usize,
}

/// One object of an [`ObjectTable`]: a container and where its references are,
/// or any other value, with the string or data bytes it takes in the file and
/// once read.
enum Object {
    Container { refs_at: usize, count: usize },
    Value { encoded: u64, payload: u64 },
}

/// The big-endian integer `width` bytes wide at `at`, if `bytes` holds all of it.
/// `width` is at most 8, which every caller's width is by construction.
fn big_endian(bytes: &[u8], at: usize, width: usize) -> Option<u64> {
    let field = bytes.get(at..at.checked_add(width)?)?;
    let mut padded = [0; 8];
    padded[8 - width..].copy_from_slice(field);
    Some(u64::from_be_bytes(padded))
}

impl ObjectTable<'_> {
    /// The table `bytes` describes, or `None` where the `plist` reader refuses
    /// the trailer before it reads a single object.
    fn read(bytes: &[u8]) -> Option<ObjectTable<'_>> {
        let body_len = bytes.len().checked_sub(32)?;
        let trailer = &bytes[body_len..];
        let field = |at| usize::try_from(big_endian(trailer, at, 8)?).ok();
        let widths = [1, 2, 3, 4, 8];
        let (offset_size, ref_size) = (usize::from(trailer[6]), usize::from(trailer[7]));
        let table = ObjectTable {
            bytes,
            body_len,
            offset_size,
            ref_size,
            objects: field(8)?,
            root: field(16)?,
            offsets_at: field(24)?,
        };
        let offsets_end = table
            .offsets_at
            .checked_add(table.objects.checked_mul(offset_size)?)?;
        (widths.contains(&offset_size)
            && widths.contains(&ref_size)
            && offsets_end <= body_len
            && table.root < table.objects)
            .then_some(table)
    }

    /// Object `index`, or `None` where the reader refuses it when it gets there.
    fn object(&self, index: usize) -> Option<Object> {
        let at = self.offsets_at + index * self.offset_size;
        let at = usize::try_from(big_endian(self.bytes, at, self.offset_size)?).ok()?;
        let token = *self.bytes[..self.body_len].get(at)?;
        let (kind, short_len) = (token >> 4, token & 0x0f);
        let (len, after) = if short_len == 0x0f && matches!(kind, 0x4 | 0x5 | 0x6 | 0xa | 0xd) {
            let width = 1 << (self.bytes.get(at + 1)? & 0x03);
            (big_endian(self.bytes, at + 2, width)?, at + 2 + width)
        } else {
            (u64::from(short_len), at + 1)
        };
        let len = usize::try_from(len).ok()?;
        // The reader measures from the start of the object, so what it takes can run
        // into the trailer by the bytes of the token and the length.
        let fits = |bytes: usize| {
            at.checked_add(bytes)
                .is_some_and(|end| end <= self.body_len)
        };
        let object = match kind {
            0xa | 0xd => {
                let count = if kind == 0xd {
                    len.checked_mul(2)?
                } else {
                    len
                };
                fits(count.checked_mul(self.ref_size)?).then_some(Object::Container {
                    refs_at: after,
                    count,
                })?
            }
            0x4..=0x6 => {
                // A UTF-16 string takes two bytes a unit in the file and up to
                // three as the UTF-8 the reader turns it into.
                let (encoded, payload) = if kind == 0x6 {
                    (len.checked_mul(2)?, len.checked_mul(3)?)
                } else {
                    (len, len)
                };
                fits(encoded).then_some(Object::Value {
                    encoded: u64::try_from(encoded).ok()?,
                    payload: u64::try_from(payload).ok()?,
                })?
            }
            _ => Object::Value {
                encoded: 0,
                payload: 0,
            },
        };
        Some(object)
    }

    /// The object the reference `n` of the container at `refs_at` names, if the
    /// table holds one.
    fn reference(&self, refs_at: usize, n: usize) -> Option<usize> {
        let object = big_endian(self.bytes, refs_at + n * self.ref_size, self.ref_size)?;
        usize::try_from(object)
            .ok()
            .filter(|&object| object < self.objects)
    }
}

/// How much a binary plist grows, in estimated bytes, from the copies the `plist`
/// reader makes of its shared objects: it copies an object into every place that
/// refers to it while it builds the tree, so an object table that refers to one array
/// ten times per level grows tenfold per level, and a file of 134 bytes reaches
/// gigabytes well within the depth the reader allows. The walk stops once the copies
/// pass the limit, and returns what they came to by then; `None` when the reader
/// refuses the trailer before reading any object.
///
/// Only copies count, each a use of an object after its first. A copied container
/// counts its whole expanded size, [`EXPANDED_VALUE_COST`] per value plus every
/// string and data byte inside; a copied string, data or other scalar counts only
/// its own bytes. Exponential growth needs a shared container, while every writer
/// shares each repeated key and boolean, so a record file is not refused for its
/// keys, and a file that shares nothing adds nothing however large it is.
///
/// The reader reads each object by its index, and two indices can name the same
/// bytes. So a first use is free only while what the first uses so far take in the
/// file fits in it, as it does when no two objects overlap; past that, a first use
/// is a copy too.
///
/// Reads only the trailer, the offset table, each container's references and each
/// value's length, and settles each object's expanded size once. Anything the
/// reader would refuse counts as little as it can, except a reference the reader
/// stops at (one past the last object, or back into an object still being walked,
/// a cycle), which costs a value, so a malformed file cannot keep the walk going
/// for free.
fn shared_copies(bytes: &[u8]) -> Option<u64> {
    #[derive(Clone, Copy)]
    enum Seen {
        Not,
        Walking,
        Container { size: u64 },
        Value { payload: u64 },
    }
    /// A container whose references are still being walked.
    struct Open {
        object: usize,
        refs_at: usize,
        count: usize,
        walked: usize,
        size: u64,
    }
    let table = ObjectTable::read(bytes)?;
    let mut seen = vec![Seen::Not; table.objects];
    let mut open: Vec<Open> = Vec::new();
    let mut copies = 0u64;
    let mut unshared_left = table.body_len as u64;
    let mut first_use = |encoded: u64| {
        let overlaps = encoded > unshared_left;
        unshared_left = unshared_left.saturating_sub(encoded);
        overlaps
    };
    let mut next = Some(table.root);
    loop {
        if copies > MAX_EXPANDED_BYTES {
            return Some(copies);
        }
        let (settled, copied) = match next.take() {
            Some(object) => match seen[object] {
                Seen::Not => match table.object(object).unwrap_or(Object::Value {
                    encoded: 0,
                    payload: 0,
                }) {
                    Object::Container { refs_at, count } => {
                        seen[object] = Seen::Walking;
                        let references = (count * table.ref_size) as u64;
                        if first_use(references) {
                            copies = copies.saturating_add(EXPANDED_VALUE_COST * count as u64);
                        }
                        open.push(Open {
                            object,
                            refs_at,
                            count,
                            walked: 0,
                            size: EXPANDED_VALUE_COST,
                        });
                        continue;
                    }
                    Object::Value { encoded, payload } => {
                        seen[object] = Seen::Value { payload };
                        let copied = if first_use(encoded) { payload } else { 0 };
                        (EXPANDED_VALUE_COST + payload, copied)
                    }
                },
                Seen::Walking => (0, EXPANDED_VALUE_COST),
                Seen::Container { size } => (size, size),
                Seen::Value { payload } => (EXPANDED_VALUE_COST + payload, payload),
            },
            None => {
                let container = open
                    .last_mut()
                    .expect("a container is open between objects");
                if container.walked < container.count {
                    next = table.reference(container.refs_at, container.walked);
                    container.walked += 1;
                    if next.is_none() {
                        copies = copies.saturating_add(EXPANDED_VALUE_COST);
                    }
                    continue;
                }
                let size = container.size;
                seen[container.object] = Seen::Container { size };
                open.pop();
                (size, 0)
            }
        };
        copies = copies.saturating_add(copied);
        let Some(parent) = open.last_mut() else {
            return Some(copies);
        };
        parent.size = parent.size.saturating_add(settled);
    }
}

/// The encoding a plist pass writes, settled from `--plist-format` and the
/// target's bytes. It has no `follow`: by the time anything reads it, the target
/// has been looked at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Encoding {
    Xml,
    Binary,
}

/// What a plist pass settles once from TARGET's bytes, before any input is parsed:
/// the encoding it writes, and what the target's bytes turned out to be. Both come
/// from one [`CurrentBytes::classify`], so the encoding `follow` writes and
/// whether a value the file holds may carry over into it can never disagree (#44).
#[derive(Clone, Copy, Debug)]
pub struct PlistSession {
    encoding: Encoding,
    current: CurrentBytes,
}

impl Format for Plist {
    type Leaf = PlistLeaf;
    const KIND: FormatKind = FormatKind::Plist;
    type Flags = PlistFormat;
    type Session = PlistSession;

    fn parse(bytes: &[u8]) -> Result<Node<PlistLeaf>, ParseFailure> {
        if bytes.starts_with(b"bplist00")
            && shared_copies(bytes).is_some_and(|copies| copies > MAX_EXPANDED_BYTES)
        {
            return Err(ParseFailure::TooLarge);
        }
        let is_xml = reads_as_xml(bytes);
        let bytes = &*if is_xml || bytes.starts_with(b"bplist00") {
            Cow::Borrowed(bytes)
        } else {
            openstep_as_macos_reads_it(bytes)?
        };
        // The reader refuses XML that is not UTF-8, in its own words.
        let xml = std::str::from_utf8(bytes).ok().filter(|_| is_xml);
        if let Some((text, at)) = xml.and_then(|text| Some((text, undefined_entity(text)?))) {
            let message = "a reference to an entity other than XML's own five";
            return Err(ParseFailure::syntax_at(text, at, message));
        }
        let value = plist::Value::from_reader(Cursor::new(bytes)).map_err(|error| {
            let message = error.to_string();
            if error.is_io() || error.is_eof() {
                ParseFailure::syntax("ends early or is malformed")
            } else if message.starts_with("DepthLimit") {
                ParseFailure::TooDeep
            } else {
                ParseFailure::syntax(message)
            }
        })?;
        if xml.is_some_and(|text| !closes_its_plist_element(text)) {
            return Err(ParseFailure::syntax(
                "ends before the `</plist>` that closes its `<plist>`",
            ));
        }
        Plist::decode(&value)
    }

    fn session(current: &[u8], plist_format: &PlistFormat) -> PlistSession {
        let current = CurrentBytes::classify(current);
        let encoding = match *plist_format {
            PlistFormat::Follow if current == CurrentBytes::Binary => Encoding::Binary,
            // An XML target keeps its encoding; absent and unrecognized ones have
            // nothing to follow, so they get the canonical encoding.
            PlistFormat::Follow | PlistFormat::Xml => Encoding::Xml,
            PlistFormat::Binary => Encoding::Binary,
        };
        PlistSession { encoding, current }
    }

    fn reencodes(session: &PlistSession) -> bool {
        matches!(
            (session.current, session.encoding),
            (CurrentBytes::Binary, Encoding::Xml) | (CurrentBytes::Xml, Encoding::Binary)
        )
    }

    fn refuse_on_write(
        result: &Node<PlistLeaf>,
        target: &Node<PlistLeaf>,
        session: &PlistSession,
        emits: bool,
    ) -> Result<Vec<Warning<PlistLeaf>>, Error> {
        if session.encoding == Encoding::Binary {
            return Ok(Vec::new());
        }
        // Passing a value through is only honest while the occurrence the file
        // already had is one this run still writes at the same place. The target's
        // own copy may be pruned, which would leave the byte in the file only
        // because we just wrote it -- and only when the target is already XML, since
        // rewriting a binary plist emits every byte anew. A run that emits nothing
        // leaves the file as it is, in whichever encoding that is.
        let current = session.current;
        let mut carried = Carried::default();
        if current == CurrentBytes::Xml || !emits {
            carry_over(vec![target], vec![result], &mut carried);
        }
        let mut kept = Kept::default();
        check_xml_representable(
            result,
            &carried,
            current,
            &mut DiagnosticPath::new(),
            &mut kept,
        )?;
        Ok(kept.into_warnings())
    }

    fn normalize_for_run(
        node: &Node<PlistLeaf>,
        session: &PlistSession,
    ) -> Result<Option<Normalization<PlistLeaf>>, Error> {
        if session.encoding == Encoding::Binary {
            return Ok(None);
        }
        let needs_floor = scan_dates(node).map_err(|steps| {
            let path: DiagnosticPath = steps.into_iter().rev().collect();
            Error::PlistDateOutOfRange {
                path: path.render(Plist::KIND.path_sep()),
            }
        })?;
        if !needs_floor {
            return Ok(None);
        }
        let mut normalized = node.clone();
        let mut rewritten = Rewrites::new();
        floor_dates_to_whole_seconds(&mut normalized, &mut DiagnosticPath::new(), &mut rewritten)?;
        Ok(Some(Normalization {
            node: normalized,
            rewritten,
        }))
    }

    fn serialize(
        node: &Node<PlistLeaf>,
        _target: &Node<PlistLeaf>,
        _current: &[u8],
        session: &PlistSession,
        _pairing: &Pairing,
    ) -> Result<Vec<u8>, Error> {
        let value = Plist::encode(node);
        let mut buf = Vec::new();
        if session.encoding == Encoding::Binary {
            value
                .to_writer_binary(&mut buf)
                .map_err(Error::PlistSerialize)?;
        } else {
            value
                .to_writer_xml(&mut buf)
                .map_err(Error::PlistSerialize)?;
            // The XML writer ends at `</plist>` with no trailing newline; add one
            // for a consistent canonical form (matching the JSON path). Binary
            // output is left exactly as written.
            buf.push(b'\n');
        }
        Ok(buf)
    }
}

/// Completes the pass-through report for a byte XML cannot carry.
const XML_UNREPRESENTABLE_REMEDY: &str =
    "pass --plist-format binary (or set `binary = true`) to store it properly";

/// What a run says of the characters it keeps past the first [`NAMED`].
const MORE_KEPT: &str = "keys and strings hold a character XML 1.0 cannot represent, and \
     are kept as they are because the file already holds them; pass --plist-format binary \
     (or set `binary = true`) to store them properly";

/// Why an XML run cannot keep a date as it stands -- the tail of the normalization
/// warning and of the collapse warning.
const XML_DATE_RESOLUTION: &str =
    "an XML plist carries dates at one-second resolution; pass --plist-format \
     binary to keep the full value";

// CFPropertyList's XML parser accepts only whole seconds, but the `plist` crate
// writes an RFC 3339 fraction whenever it has one -- which is always for a date
// read out of a binary plist, where dates are `f64` seconds since 2001. Applied on
// *read* rather than on write so BASE, TARGET and DESIRED agree: flooring only the
// bytes leaving the writer would make a floored TARGET never equal its fractional
// BASE, and a managed date key could then never be pruned.
fn floor_dates_to_whole_seconds(
    node: &mut Node<PlistLeaf>,
    path: &mut DiagnosticPath,
    rewritten: &mut Rewrites,
) -> Result<(), Error> {
    match node {
        Node::Map(m) => {
            for (key, value) in m.iter_mut() {
                path.push(Step::Key(key.clone()));
                floor_dates_to_whole_seconds(value, path, rewritten)?;
                path.pop();
            }
        }
        Node::Array(a) => {
            for (index, element) in a.iter_mut().enumerate() {
                path.push(Step::Index(index));
                floor_dates_to_whole_seconds(element, path, rewritten)?;
                path.pop();
            }
        }
        Node::Leaf(leaf) => {
            let PlistLeaf::Date(date) = leaf else {
                return Ok(());
            };
            let floored = floor_date(*date).ok_or_else(|| Error::PlistDateOutOfRange {
                path: path.render(Plist::KIND.path_sep()),
            })?;
            if floored == *date {
                return Ok(());
            }
            *node = Node::Leaf(PlistLeaf::Date(floored));
            rewritten.push(|| Normalized {
                path: path.clone(),
                because: XML_DATE_RESOLUTION,
            });
        }
    }
    Ok(())
}

/// The first character an XML plist cannot carry unchanged, if any. Rust strings
/// are valid UTF-8, so unpaired surrogates cannot occur; what remains is the C0
/// controls plus the two non-characters. Tab, newline and carriage return survive
/// -- the first two literally, CR as the `&#13;` the `plist` crate writes for it.
fn xml_unrepresentable(text: &str) -> Option<char> {
    text.chars().find(|&c| {
        (c < '\u{20}' && c != '\t' && c != '\n' && c != '\r') || c == '\u{fffe}' || c == '\u{ffff}'
    })
}

/// What the bytes a plist run is about to overwrite turn out to be. Two questions
/// are asked of them -- which encoding a `follow` run writes, and whether an
/// unrepresentable value the file already holds may pass into the bytes the run
/// emits -- and one classification answers both, so they cannot disagree about the
/// same file. A run that emits nothing passes every value through whatever the
/// answer, since nothing it holds is written anew.
///
/// `Absent` and `Unrecognized` are kept apart even though both write XML and carry
/// nothing into what the run emits: only one of them is a statement about the
/// file's contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CurrentBytes {
    /// Nothing to overwrite: the file is missing, empty, or entirely whitespace.
    Absent,
    Binary,
    Xml,
    /// Present, but neither encoding. Treated as not-XML, so nothing carries over
    /// into what the run emits.
    Unrecognized,
}

impl CurrentBytes {
    fn classify(bytes: &[u8]) -> CurrentBytes {
        if bytes.starts_with(b"bplist0") {
            return CurrentBytes::Binary;
        }
        // Settled before anything is skipped: a file holding only a comment holds
        // something, and blaming an absent target for its contents would be wrong.
        if is_blank(bytes) {
            return CurrentBytes::Absent;
        }
        let mut rest = bytes
            .strip_prefix(BYTE_ORDER_MARK.as_bytes())
            .unwrap_or(bytes);
        loop {
            rest = match rest.iter().position(|b| !b.is_ascii_whitespace()) {
                Some(i) => &rest[i..],
                None => return CurrentBytes::Unrecognized,
            };
            if rest.starts_with(b"<?xml")
                || rest.starts_with(b"<!DOCTYPE")
                || rest.starts_with(b"<plist")
            {
                return CurrentBytes::Xml;
            }
            // A comment or a processing instruction ahead of the declaration is well
            // formed and every plist parser reads it, so skip it and ask again. Each
            // pass consumes the opener it matched, so this terminates.
            let (opener, closer): (&[u8], &[u8]) = if rest.starts_with(b"<!--") {
                (b"<!--", b"-->")
            } else if rest.starts_with(b"<?") {
                (b"<?", b"?>")
            } else {
                return CurrentBytes::Unrecognized;
            };
            let body = &rest[opener.len()..];
            match body
                .windows(closer.len())
                .position(|window| window == closer)
            {
                Some(end) => rest = &body[end + closer.len()..],
                None => return CurrentBytes::Unrecognized,
            }
        }
    }
}

/// What the nodes at one managed path hold: the unrepresentable strings among them,
/// and the nodes a key further down. The path stops at an array, as a managed one
/// does, so an array stands for its elements, and one that only moved within its
/// array is still where the file had it.
#[derive(Default)]
struct Level<'n> {
    values: HashSet<&'n str>,
    below: HashMap<&'n str, Vec<&'n Node<PlistLeaf>>>,
}

impl<'n> Level<'n> {
    fn of(mut nodes: Vec<&'n Node<PlistLeaf>>) -> Level<'n> {
        let mut level = Level::default();
        while let Some(node) = nodes.pop() {
            match node {
                Node::Map(m) => {
                    for (key, value) in m {
                        level.below.entry(key).or_default().push(value);
                    }
                }
                Node::Array(a) => nodes.extend(a),
                Node::Leaf(PlistLeaf::String(text)) if xml_unrepresentable(text).is_some() => {
                    level.values.insert(text);
                }
                Node::Leaf(_) => {}
            }
        }
        level
    }
}

/// The texts that are in the output for a reason other than this run, keys and
/// values kept apart: a byte the file holds as a key says nothing about writing it
/// as a value.
///
/// Position decides *pre-existence* -- a text still at the place the file had it is
/// one the run did not put there -- but licensing is by text: once such an
/// occurrence survives, the byte is in the file regardless, so moving a value to
/// another key introduces nothing. When the target's own copy is pruned instead,
/// nothing carries over and the byte becomes this run's alone.
#[derive(Default)]
struct Carried<'n> {
    keys: HashSet<&'n str>,
    values: HashSet<&'n str>,
}

/// Collects into `carried` what `target` and `result`, the nodes each document
/// holds at one managed path, both hold there or below.
fn carry_over<'n>(
    target: Vec<&'n Node<PlistLeaf>>,
    result: Vec<&'n Node<PlistLeaf>>,
    carried: &mut Carried<'n>,
) {
    let (target, mut result) = (Level::of(target), Level::of(result));
    carried
        .values
        .extend(target.values.intersection(&result.values));
    for (key, target_below) in target.below {
        let Some(result_below) = result.below.remove(key) else {
            continue;
        };
        if xml_unrepresentable(key).is_some() {
            carried.keys.insert(key);
        }
        carry_over(target_below, result_below, carried);
    }
}

/// The characters XML cannot carry that a run keeps: a warning for each of the
/// first [`NAMED`], and how many more there are.
#[derive(Default)]
struct Kept {
    named: Vec<Warning<PlistLeaf>>,
    more: usize,
}

impl Kept {
    fn into_warnings(self) -> Vec<Warning<PlistLeaf>> {
        let mut warnings = self.named;
        if self.more > 0 {
            warnings.push(Warning {
                path: DiagnosticPath::new(),
                kind: WarningKind::MoreAlike {
                    more: self.more,
                    what: MORE_KEPT,
                },
            });
        }
        warnings
    }
}

/// Refuse a value XML cannot carry when this run introduces it; report one the
/// file already held, since passing it through still writes a file only macOS can
/// read. A UID is refused wherever it came from: an XML plist has no way to spell
/// one, so no XML target can already hold it.
///
/// `carried` must be empty unless the target is itself XML or the run emits
/// nothing -- rewriting a binary plist as XML writes every byte anew, so nothing in
/// it counts as already written, and dropping that gate reopens issue #33.
fn check_xml_representable(
    node: &Node<PlistLeaf>,
    carried: &Carried<'_>,
    current: CurrentBytes,
    path: &mut DiagnosticPath,
    kept: &mut Kept,
) -> Result<(), Error> {
    let judge =
        |text: &str, as_key: bool, path: &DiagnosticPath, kept: &mut Kept| -> Result<(), Error> {
            let Some(character) = xml_unrepresentable(text) else {
                return Ok(());
            };
            let side = if as_key {
                &carried.keys
            } else {
                &carried.values
            };
            if side.contains(text) {
                if kept.named.len() == NAMED {
                    kept.more += 1;
                    return Ok(());
                }
                kept.named.push(Warning {
                    path: path.clone(),
                    kind: WarningKind::NonConformingByteKept {
                        character,
                        because: XML_UNREPRESENTABLE_REMEDY,
                    },
                });
                return Ok(());
            }
            Err(Error::PlistXmlUnrepresentable {
                path: path.render(Plist::KIND.path_sep()),
                character,
                current,
            })
        };
    match node {
        Node::Map(m) => {
            for (key, value) in m {
                path.push(Step::Key(key.clone()));
                judge(key, true, path, kept)?;
                check_xml_representable(value, carried, current, path, kept)?;
                path.pop();
            }
        }
        Node::Array(a) => {
            for (index, element) in a.iter().enumerate() {
                path.push(Step::Index(index));
                check_xml_representable(element, carried, current, path, kept)?;
                path.pop();
            }
        }
        Node::Leaf(PlistLeaf::String(text)) => judge(text, false, path, kept)?,
        Node::Leaf(PlistLeaf::Uid(_)) => {
            return Err(Error::PlistUidInXml {
                path: path.render(Plist::KIND.path_sep()),
            })
        }
        Node::Leaf(_) => {}
    }
    Ok(())
}

/// A date as a diagnostic prints it. `to_xml_format` **panics** outside years
/// 0..=9999, and rendering happens on every path -- including a binary write,
/// which is allowed to carry such a date -- so an out-of-range date prints as
/// seconds from the epoch rather than aborting the run.
struct RenderedDate(plist::Date);

impl fmt::Display for RenderedDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let date = self.0;
        if date_valid_in_xml(date) {
            return f.write_str(&date.to_xml_format());
        }
        let (since, side) = match SystemTime::from(date).duration_since(SystemTime::UNIX_EPOCH) {
            Ok(after) => (after, "after"),
            Err(before) => (before.duration(), "before"),
        };
        // The whole duration, not `as_secs`: two instants in the same second must
        // not render alike, or `--diff` prints a change with byte-identical sides.
        write!(
            f,
            "{}.{:09}s {side} 1970",
            since.as_secs(),
            since.subsec_nanos()
        )
    }
}

/// Whether `date` is valid in the RFC 3339 form an XML plist uses. The
/// `plist` crate **panics** rather than erroring outside years 0..=9999 -- in its
/// writer and in `to_xml_format`, which `PlistLeaf`'s `Display` reaches -- so a run that
/// only passes such a value through would abort instead of refusing.
fn date_valid_in_xml(date: plist::Date) -> bool {
    // Seconds from the Unix epoch to the start of year 0 and of year 10000.
    const YEAR_0: i128 = -62_167_219_200;
    const YEAR_10000: i128 = 253_402_300_800;
    let seconds = match SystemTime::from(date).duration_since(SystemTime::UNIX_EPOCH) {
        Ok(since) => i128::from(since.as_secs()),
        // `as_secs` truncates toward zero, so a fraction before the epoch is one
        // second further back than it reports.
        Err(before) => {
            let d = before.duration();
            -(i128::from(d.as_secs()) + i128::from(d.subsec_nanos() != 0))
        }
    };
    (YEAR_0..YEAR_10000).contains(&seconds)
}

/// One read-only pass over the dates: refuse any the XML writer cannot render, and
/// report whether a floor is needed. The range check has to come first, so it is
/// done here rather than in a second traversal.
///
/// The path is built only on the error branch, unwinding -- this runs over all three
/// inputs on every run, and cloning a key per level to describe a failure that
/// almost never happens is the wrong trade.
fn scan_dates(node: &Node<PlistLeaf>) -> Result<bool, Vec<Step>> {
    let mut needs_floor = false;
    match node {
        Node::Map(m) => {
            for (key, value) in m {
                match scan_dates(value) {
                    Ok(found) => needs_floor |= found,
                    Err(mut below) => {
                        below.push(Step::Key(key.clone()));
                        return Err(below);
                    }
                }
            }
        }
        Node::Array(a) => {
            for (index, element) in a.iter().enumerate() {
                match scan_dates(element) {
                    Ok(found) => needs_floor |= found,
                    Err(mut below) => {
                        below.push(Step::Index(index));
                        return Err(below);
                    }
                }
            }
        }
        Node::Leaf(PlistLeaf::Date(date)) => {
            if !date_valid_in_xml(*date) {
                return Err(Vec::new());
            }
            needs_floor = floor_date(*date) != Some(*date);
        }
        Node::Leaf(_) => {}
    }
    Ok(needs_floor)
}

// Flooring moves an instant toward the past, which for a pre-epoch date means
// *away* from the epoch (-1.5s floors to -2s) -- so neither arm can assume the
// result is representable just because the input was. Both go through the checked
// arithmetic and keep the original date if it isn't; unreachable via the plist
// parsers (an `f64` loses its fraction long before that magnitude, and RFC 3339
// caps the year at 9999), but not something to leave to a panicking operator.
fn floor_date(date: plist::Date) -> Option<plist::Date> {
    let floored = match SystemTime::from(date).duration_since(SystemTime::UNIX_EPOCH) {
        Ok(since_epoch) => {
            SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(since_epoch.as_secs()))
        }
        Err(before_epoch) => {
            let before_epoch = before_epoch.duration();
            let whole_seconds = before_epoch
                .as_secs()
                .checked_add(u64::from(before_epoch.subsec_nanos() != 0));
            whole_seconds
                .and_then(|secs| SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(secs)))
        }
    };
    floored.map(plist::Date::from)
}

impl From<&PlistLeaf> for plist::Value {
    fn from(plist_leaf: &PlistLeaf) -> plist::Value {
        match plist_leaf {
            PlistLeaf::Bool(b) => plist::Value::Boolean(*b),
            PlistLeaf::Int(i) => plist::Value::Integer((*i).into()),
            PlistLeaf::Uint(u) => plist::Value::Integer((*u).into()),
            PlistLeaf::Float(f) => plist::Value::Real(f.0),
            PlistLeaf::String(s) => plist::Value::String(s.clone()),
            PlistLeaf::Date(d) => plist::Value::Date(*d),
            PlistLeaf::Data(bytes) => plist::Value::Data(bytes.clone()),
            PlistLeaf::Uid(u) => plist::Value::Uid(plist::Uid::new(*u)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::PLIST_MAX_DEPTH;
    use crate::reconcile::{reconcile, Options};
    use std::collections::HashMap;

    fn pint(i: i64) -> plist::Value {
        plist::Value::Integer(i.into())
    }

    fn pdict_of(pairs: Vec<(&str, plist::Value)>) -> plist::Value {
        plist::Value::Dictionary(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    fn binary(value: &plist::Value) -> Vec<u8> {
        let mut bytes = Vec::new();
        value.to_writer_binary(&mut bytes).unwrap();
        bytes
    }

    /// What a string counts toward [`shared_copies`]: its bytes, or three a UTF-16
    /// unit for one the writer stores as UTF-16 because it is not ASCII.
    fn string_payload(text: &str) -> u64 {
        if text.is_ascii() {
            text.len() as u64
        } else {
            3 * text.encode_utf16().count() as u64
        }
    }

    /// What [`shared_copies`] counts for `value` as the `plist` writer lays it out:
    /// the writer shares each equal scalar, keys included, and never a container,
    /// so every occurrence of a scalar after its first is a copy of its bytes.
    fn counted(value: &plist::Value) -> u64 {
        let mut occurrences: HashMap<String, (u64, u64)> = HashMap::new();
        let mut note = |identity: String, payload: u64| {
            occurrences.entry(identity).or_insert((0, payload)).0 += 1;
        };
        let mut pending = vec![value];
        while let Some(value) = pending.pop() {
            match value {
                plist::Value::Dictionary(d) => {
                    for (key, value) in d {
                        note(format!("string {key}"), string_payload(key));
                        pending.push(value);
                    }
                }
                plist::Value::Array(a) => pending.extend(a),
                plist::Value::String(s) => note(format!("string {s}"), string_payload(s)),
                plist::Value::Data(d) => note(format!("data {d:?}"), d.len() as u64),
                other => note(format!("{other:?}"), 0),
            }
        }
        occurrences
            .values()
            .map(|&(times, payload)| (times - 1) * payload)
            .sum()
    }

    #[test]
    fn the_expansion_walk_counts_each_reference_after_an_objects_first() {
        // Over 256 objects, references and offsets take two bytes each.
        let small = pdict_of(vec![
            ("a", pint(1)),
            ("s", plist::Value::String("x".into())),
        ]);
        let distinct: Vec<plist::Value> = (0..300)
            .map(|i| plist::Value::String(format!("value {i}")))
            .collect();
        let records: Vec<plist::Value> = (0..300)
            .map(|i| {
                pdict_of(vec![
                    ("id", pint(i)),
                    ("name", plist::Value::String(format!("record {i}"))),
                    ("kind", plist::Value::String("shared".into())),
                    ("label", plist::Value::String("caf\u{e9} shared".into())),
                    ("blob", plist::Value::Data(vec![0; 20])),
                    ("on", plist::Value::Boolean(i % 2 == 0)),
                ])
            })
            .collect();
        let large = pdict_of(vec![
            ("records", plist::Value::Array(records)),
            (
                "nested",
                plist::Value::Array(vec![small.clone(), small.clone()]),
            ),
        ]);
        assert_eq!(
            shared_copies(&binary(&plist::Value::Array(distinct))),
            Some(0)
        );
        assert!(counted(&large) > 0, "the shared values are what this tests");
        for value in [small, large] {
            assert_eq!(shared_copies(&binary(&value)), Some(counted(&value)));
        }
    }

    #[test]
    fn a_record_file_is_not_refused_for_the_keys_it_shares() {
        // Every writer shares each repeated key and boolean; at 256 bytes a reuse,
        // these 300,000 records would pass the limit on their keys alone.
        let records: Vec<plist::Value> = (0..300_000)
            .map(|i| {
                pdict_of(vec![
                    ("id", pint(i)),
                    ("name", plist::Value::String(format!("record {i}"))),
                    ("on", plist::Value::Boolean(i % 2 == 0)),
                ])
            })
            .collect();
        let value = plist::Value::Array(records);
        let copies = shared_copies(&binary(&value)).unwrap();
        assert_eq!(copies, counted(&value));
        assert!(copies < MAX_EXPANDED_BYTES / 100, "{copies}");
    }

    /// A binary plist of `objects` laid end to end after the header, whose offset
    /// table gives entry `n` the offset of `objects[entries[n]]`, so two entries
    /// can name the same bytes. Two-byte references; entry 0 is the root.
    fn table_of(objects: &[Vec<u8>], entries: &[usize]) -> Vec<u8> {
        let mut bytes = b"bplist00".to_vec();
        let mut starts = Vec::new();
        for object in objects {
            starts.push(bytes.len() as u32);
            bytes.extend(object);
        }
        let table_at = bytes.len() as u64;
        for &entry in entries {
            bytes.extend(starts[entry].to_be_bytes());
        }
        bytes.extend([0; 6]);
        bytes.extend([4, 2]);
        bytes.extend((entries.len() as u64).to_be_bytes());
        bytes.extend(0u64.to_be_bytes());
        bytes.extend(table_at.to_be_bytes());
        bytes
    }

    /// An array object of `refs`, with a two-byte length and two-byte references.
    fn array_of(refs: impl IntoIterator<Item = u16>) -> Vec<u8> {
        let refs: Vec<u16> = refs.into_iter().collect();
        let mut object = vec![0xaf, 0x11];
        object.extend((refs.len() as u16).to_be_bytes());
        for reference in refs {
            object.extend(reference.to_be_bytes());
        }
        object
    }

    #[test]
    fn entries_that_name_the_same_bytes_count_as_copies() {
        // Entries 1 to 3 all name one 100-byte data object; the reader reads it
        // once per entry, so the second and third are copies.
        let data = [vec![0x4f, 0x10, 100], vec![0; 100]].concat();
        let file = table_of(&[array_of(1..=3), data], &[0, 1, 1, 1]);
        assert_eq!(shared_copies(&file), Some(200));
    }

    #[test]
    fn a_copied_container_counts_every_value_in_it() {
        // The root holds one array twice, and the array holds one string twice:
        // inside it the second "abc" is a copy of its 3 bytes, and the second use
        // of the array copies its whole expanded size, a value for itself and one
        // for each "abc" with its bytes.
        let file = table_of(
            &[array_of([1, 1]), array_of([2, 2]), b"\x53abc".to_vec()],
            &[0, 1, 2],
        );
        let array = 3 * EXPANDED_VALUE_COST + 2 * 3;
        assert_eq!(shared_copies(&file), Some(3 + array));
    }

    #[test]
    fn a_reference_the_reader_stops_at_costs_a_value() {
        // The array's one reference names an entry past the last.
        assert_eq!(
            shared_copies(&table_of(&[array_of([1])], &[0])),
            Some(EXPANDED_VALUE_COST)
        );
    }

    #[test]
    fn an_entry_aliasing_a_container_past_the_allowance_pays_for_its_references() {
        // Entry 1 names the root array's bytes again. Its thirteen two-byte
        // references no longer fit in what the file has left once the root's are
        // counted, so its first use is a copy at a value a reference; inside it,
        // the reference back to itself is a cycle and costs one more. The `true`
        // it repeats is free.
        let references = [2, 1].into_iter().chain([2; 11]);
        let file = table_of(&[array_of(references), vec![0x09]], &[0, 0, 1]);
        assert_eq!(shared_copies(&file), Some(14 * EXPANDED_VALUE_COST));
    }

    #[test]
    fn entries_that_alias_one_array_cannot_keep_the_walk_going_for_free() {
        // Every entry names the array, whose references name every other entry:
        // each nested use is a copy, and the walk stops at the limit at once
        // rather than taking a step for every pair.
        let references = 60_000;
        let file = table_of(&[array_of(1..=references)], &[0; 60_001]);
        let started = std::time::Instant::now();
        assert!(shared_copies(&file).unwrap() > MAX_EXPANDED_BYTES);
        assert!(started.elapsed().as_secs() < 5);
    }

    /// How many values `value` holds, and the bytes of its strings and data.
    fn size_of(value: &plist::Value) -> (u64, u64) {
        let of_all = |values: &mut dyn Iterator<Item = &plist::Value>| {
            values
                .map(size_of)
                .fold((1, 0), |sum, size| (sum.0 + size.0, sum.1 + size.1))
        };
        match value {
            plist::Value::Array(a) => of_all(&mut a.iter()),
            plist::Value::Dictionary(d) => {
                let (values, payload) = of_all(&mut d.values());
                (
                    values,
                    payload + d.keys().map(|key| key.len() as u64).sum::<u64>(),
                )
            }
            plist::Value::String(s) => (1, s.len() as u64),
            plist::Value::Data(d) => (1, d.len() as u64),
            _ => (1, 0),
        }
    }

    // Whatever one byte is changed to, a file the reader takes holds no more than the
    // walk counted, beside what the file itself has room for.
    #[test]
    fn the_expansion_walk_counts_every_object_the_reader_accepts() {
        let level = |fan: u8, next: u8| [vec![0xa0 | fan], vec![next; fan.into()]].concat();
        let levels = [
            level(9, 2),
            level(9, 3),
            level(9, 4),
            b"\x5f\x10\x03abc".to_vec(),
        ];
        // The offsets stand before the last object, so that it ends at the trailer, whose
        // first bytes the reader does not look at.
        let ending_with = |last: &[u8], unread: [u8; 6]| {
            let mut bytes = b"bplist00".to_vec();
            let mut offsets = Vec::new();
            for object in &levels {
                offsets.push(bytes.len() as u8);
                bytes.extend(object);
            }
            let table_at = bytes.len();
            offsets.insert(0, (table_at + levels.len() + 1) as u8);
            bytes.extend(&offsets);
            bytes.extend(last);
            bytes.extend(unread);
            bytes.extend([1, 1]);
            for field in [offsets.len(), 0, table_at] {
                bytes.extend((field as u64).to_be_bytes());
            }
            bytes
        };
        let (mut read, mut expanded) = (0, 0);
        for file in [
            ending_with(&[0xa2, 1, 4], [4; 6]),
            ending_with(&[0xaf, 0x10, 2, 1, 4], [4; 6]),
            ending_with(&[0xd1, 4, 1], [4; 6]),
            ending_with(&[0xdf, 0x11, 0, 1, 4, 1], [4; 6]),
            ending_with(&[0xaf], [0x10, 1, 1, 4, 4, 4]),
        ] {
            for at in 8..file.len() {
                let was = file[at];
                let changes = [was, was ^ 1, was ^ 0x10, was ^ 0x20, was.wrapping_add(1)];
                for byte in changes
                    .into_iter()
                    .chain(0..=9)
                    .chain([0x0f, 0x5f, 0xaf, 0xff])
                {
                    let mut bytes = file.clone();
                    bytes[at] = byte;
                    let Ok(value) = plist::Value::from_reader(Cursor::new(&bytes)) else {
                        continue;
                    };
                    let (values, payload) = size_of(&value);
                    let copies = shared_copies(&bytes).expect("a table the reader reads");
                    let own = bytes.len() as u64;
                    assert!(
                        values * EXPANDED_VALUE_COST + payload
                            <= copies + own * (EXPANDED_VALUE_COST + 3),
                        "{values} values, {payload} bytes, {copies} counted: byte {at} is {byte:#x}"
                    );
                    read += 1;
                    expanded += usize::from(values > own);
                }
            }
        }
        assert!(
            read > 500 && expanded > 200,
            "{read} read, {expanded} expanded"
        );
    }

    #[test]
    fn a_trailer_the_reader_refuses_is_left_to_it() {
        let valid = binary(&pdict_of(vec![("a", pint(1))]));
        let objects = u64::from_be_bytes(valid[valid.len() - 24..][..8].try_into().unwrap());
        let body_len = (valid.len() - 32) as u64;
        let with = |at_from_end: usize, field: &[u8]| {
            let mut bytes = valid.clone();
            let at = bytes.len() - at_from_end;
            bytes[at..at + field.len()].copy_from_slice(field);
            bytes
        };
        for broken in [
            valid[..31].to_vec(),
            with(26, &[0]),                    // offset size 0
            with(26, &[9]),                    // offset size 9
            with(25, &[0]),                    // reference size 0
            with(25, &[16]),                   // reference size 16
            with(24, &body_len.to_be_bytes()), // more objects than the body holds
            with(16, &objects.to_be_bytes()),  // a root past the last object
        ] {
            assert_eq!(shared_copies(&broken), None);
        }
        assert!(shared_copies(&valid).is_some());
    }

    /// An XML plist nested `depth` dictionaries deep, as text -- building it as a
    /// `plist::Value` would cost this test the recursion it is checking for.
    fn deep_xml(depth: usize) -> String {
        format!(
            "<plist version=\"1.0\">{}<integer>1</integer>{}</plist>",
            "<dict><key>a</key>".repeat(depth),
            "</dict>".repeat(depth)
        )
    }

    const WHOLE_XML: &str = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
        "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
        "<plist version=\"1.0\">\n<dict>\n\t<key>a</key>\n\t<integer>1</integer>\n</dict>\n",
        "</plist>\n",
    );

    #[test]
    fn an_xml_plist_cut_off_before_its_closing_tag_is_refused() {
        let before_tag = WHOLE_XML.strip_suffix("</plist>\n").unwrap();
        let commented = before_tag.replacen("?>\n", "?>\n<!-- c -->\n", 1);
        for cut in [
            before_tag,
            before_tag.trim_end(),
            &commented,
            "<plist><dict><key>a</key><integer>1</integer></dict>\n",
            "<plist/>\n<dict><key>a</key><integer>1</integer></dict>\n",
        ] {
            assert!(
                matches!(
                    Plist::parse(cut.as_bytes()),
                    Err(ParseFailure::Syntax(detail)) if detail.contains("`</plist>`")
                ),
                "{cut:?}"
            );
        }
    }

    #[test]
    fn a_file_the_reader_refuses_keeps_the_readers_message() {
        let trailing_nul = format!("{WHOLE_XML}\0");
        for malformed in [&WHOLE_XML[..WHOLE_XML.len() - 4], &trailing_nul] {
            assert!(
                matches!(
                    Plist::parse(malformed.as_bytes()),
                    Err(ParseFailure::Syntax(detail)) if !detail.contains("`</plist>`")
                ),
                "{malformed:?}"
            );
        }
    }

    #[test]
    fn a_closed_or_unwrapped_xml_plist_is_read() {
        let trailing = format!("{WHOLE_XML}<!-- after -->\n<?pi a <? b?>\n\u{a0}");
        let spaced = WHOLE_XML.replace("</plist>", "</plist >");
        for whole in [
            WHOLE_XML,
            WHOLE_XML.trim_end(),
            &trailing,
            &spaced,
            "<dict><key>a</key><integer>1</integer></dict>",
            "{ a = 1; }",
        ] {
            assert!(Plist::parse(whole.as_bytes()).is_ok(), "{whole:?}");
        }
    }

    /// An XML plist whose dictionary holds `body`.
    fn xml_dict(body: &str) -> String {
        format!("<?xml version=\"1.0\"?>\n<plist version=\"1.0\"><dict>{body}</dict></plist>\n")
    }

    #[test]
    fn cdata_in_a_string_or_a_key_is_read_as_the_text_it_holds() {
        for (cdata, plain) in [
            (
                "<key>k</key><string><![CDATA[a && b > \"<c>\"]]></string>",
                "<key>k</key><string>a &amp;&amp; b &gt; \"&lt;c&gt;\"</string>",
            ),
            (
                "<key>k</key><string>a&amp;<![CDATA[&lt;]]>b<![CDATA[]]><![CDATA[\u{e9}\u{1f600}]]> </string>",
                "<key>k</key><string>a&amp;&amp;lt;b\u{e9}\u{1f600} </string>",
            ),
            (
                "<key>k</key><string><![CDATA[]]]]><![CDATA[>]]></string>",
                "<key>k</key><string>]]&gt;</string>",
            ),
            (
                "<key>a<![CDATA[<b>]]></key><true/>",
                "<key>a&lt;b&gt;</key><true/>",
            ),
            (
                "<key>k</key><string><![CDATA[<!-- c --><?p?></plist>]]></string>",
                "<key>k</key><string>&lt;!-- c --&gt;&lt;?p?&gt;&lt;/plist&gt;</string>",
            ),
            (
                "<!-- <![CDATA[ --><?p <![CDATA[ ?><key>k</key><string>v<!-- <![CDATA[x]]> --></string>",
                "<key>k</key><string>v</string>",
            ),
        ] {
            let read = |body: &str| Plist::parse(xml_dict(body).as_bytes()).unwrap();
            assert_eq!(read(cdata), read(plain), "{cdata}");
        }
        let marked = format!(
            "\u{feff}{}",
            xml_dict("<key>k</key><string><![CDATA[v]]></string>")
        );
        assert_eq!(
            Plist::parse(marked.as_bytes()).unwrap(),
            Plist::parse(xml_dict("<key>k</key><string>v</string>").as_bytes()).unwrap()
        );
    }

    #[test]
    fn cdata_anywhere_else_is_refused() {
        for body in [
            "<![CDATA[junk]]><key>k</key><string>v</string>",
            "<key>k</key><true><![CDATA[junk]]></true>",
            "<key>k</key><data><![CDATA[aGVs]]>bG8=</data>",
            "<key>k</key><date><![CDATA[2020-01-02T03:04:05Z]]></date>",
            "<key>k</key><integer>4<![CDATA[2]]></integer>",
            "<key>k</key><real>1<![CDATA[.5]]></real>",
            "<key>k</key><string><![CDATA[v</string>",
        ] {
            assert!(
                matches!(
                    Plist::parse(xml_dict(body).as_bytes()),
                    Err(ParseFailure::Syntax(_))
                ),
                "{body}"
            );
        }
    }

    #[test]
    fn a_reference_to_an_entity_xml_does_not_define_is_refused() {
        let detail = |document: &str| match Plist::parse(document.as_bytes()) {
            Err(ParseFailure::Syntax(detail)) => detail,
            other => panic!("{document}: {other:?}"),
        };
        for body in [
            "<key>k</key><string>a&nbsp;b</string>",
            "<key>a&b;</key><string>v</string>",
            "<key>k</key><integer>1&x;</integer>",
        ] {
            let message = detail(&xml_dict(body));
            assert!(message.contains("other than XML's own five"), "{message}");
        }
        let declared = xml_dict("<key>k</key><string>a&x;b</string>").replacen(
            "?>\n",
            "?>\n<!DOCTYPE plist [<!ENTITY x \"y\">]>\n",
            1,
        );
        let message = detail(&declared);
        assert!(message.starts_with("line 3, column 49: "), "{message}");
        for body in [
            "<key>k</key><string>a & b;</string>",
            "<key>k&</key><true/>",
        ] {
            detail(&xml_dict(body));
        }
    }

    #[test]
    fn references_xml_defines_are_read_and_others_ignored_where_they_are_no_text() {
        for body in [
            "<key>k</key><string>&amp;&lt;&gt;&quot;&apos;&#65;&#x42;</string>",
            "<!-- &x; --><?p &x; ?><key>k</key><string><![CDATA[&<>\"']]>AB</string>",
            "<key>k</key><string>&amp;&lt;&gt;&quot;&apos;<![CDATA[]]>AB<!-- &x; --></string>",
        ] {
            let node = Plist::parse(xml_dict(body).as_bytes()).unwrap();
            assert_eq!(
                node.as_map().unwrap()["k"],
                Node::Leaf(PlistLeaf::String("&<>\"'AB".to_string())),
                "{body}"
            );
        }
        let url = xml_dict("<key>k</key><true/>").replacen(
            "?>\n",
            "?>\n<!DOCTYPE plist SYSTEM \"http://x/a.dtd?a=1&b;\">\n",
            1,
        );
        assert!(Plist::parse(url.as_bytes()).is_ok());
    }

    // The reader does not see these comments end, and dropped `a` with them.
    #[test]
    fn a_comment_in_an_openstep_plist_ends_where_it_ends() {
        let whole = Plist::parse(b"{ a = \"1\"; b = \"2\"; }").unwrap();
        for text in [
            "{ /** x **/ a = 1; /* y */ b = \"2\"; }",
            "/**/ { a = 1; /***/ b = \"2\"; /* z */ }",
            "/* a = 3; */{/*/ c = 1; */ a = 1;/*x*/b = \"2\"; }",
            "// one\r{ a = 1; // two **/\r\n b = \"2\"; } // three",
        ] {
            assert_eq!(Plist::parse(text.as_bytes()).unwrap(), whole, "{text:?}");
        }
        let latin1 = [b"/* \xe9 */ ".as_slice(), b"{ a = 1; b = \"2\"; }"].concat();
        assert_eq!(Plist::parse(&latin1).unwrap(), whole);
        for text in ["{ a = 1; /* b = 2; }", "{ a = 1; /*/ b = 2; }", "/* {}"] {
            assert!(
                matches!(Plist::parse(text.as_bytes()), Err(ParseFailure::Syntax(_))),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_value_in_angle_brackets_in_an_openstep_plist_is_refused() {
        for text in [
            "{ a = <0fbd77>; }",
            "{ a = <0f bd 77>; }",
            "{ a = <>; }",
            "{ a = (1, <0f>); }",
            "{ a = { b = (\"x\"<0f>); }; }",
            "{ <0f> = 1; }",
            "{ a = <*I5>; }",
            "{ a = <[D713]>; }",
            "/* c */ { a = /* d */<0f>; }",
        ] {
            assert!(
                matches!(
                    Plist::parse(text.as_bytes()),
                    Err(ParseFailure::Unsupported(OPENSTEP_DATA))
                ),
                "{text}"
            );
        }
        for text in [
            "{ a = \"<0f>\"; b = '<0f>'; \"<c>\" = \"\\\"<0f>\"; }",
            "/* <0f> */ { a = 1; // <0f>\n }",
            "{ a = x<0f>; }",
        ] {
            assert!(Plist::parse(text.as_bytes()).is_ok(), "{text}");
        }
        let holding = pdict_of(vec![(
            "a",
            plist::Value::String("{ b = <0f>; }".to_owned()),
        )]);
        let xml = xml_dict("<key>a</key><string>{ b = &lt;0f&gt;; }</string>");
        for bytes in [&binary(&holding), xml.as_bytes()] {
            assert_eq!(
                Plist::parse(bytes).unwrap(),
                Plist::decode(&holding).unwrap()
            );
        }
    }

    // The reader makes 755 of `0755`, and refuses a number for a key.
    #[test]
    fn a_bare_word_in_an_openstep_plist_is_a_string() {
        let text = r#"{ 80 = 0755; a=/*c*/-1.5; b = (0x1F,+1,YES); c = x"\y'z; ü = /usr/é; }"#;
        let quoted = r#"{ "80" = "0755"; "a" = "-1.5"; "b" = ("0x1F", "+1", "YES");
            "c" = "x\"\\y'z"; "ü" = "/usr/é"; }"#;
        let parse = |text: &str| Plist::parse(text.as_bytes()).unwrap();
        assert_eq!(parse(text), parse(quoted));
        let mode = &parse(text).as_map().unwrap()["80"].clone();
        assert_eq!(*mode, Node::Leaf(PlistLeaf::String("0755".to_owned())));
    }

    #[test]
    fn an_openstep_key_without_a_value_is_its_own_value() {
        let parse = |text: &str| Plist::parse(text.as_bytes()).unwrap();
        for (short, whole) in [
            ("{ a; b; }", "{ a = a; b = b; }"),
            (
                "{ a; b = c; 'd e' /* f */; }",
                "{ a = a; b = c; 'd e' = 'd e'; }",
            ),
            (
                "{ a = { b; }; c; d = (x, y); }",
                "{ a = { b = b; }; c = c; d = (x, y); }",
            ),
        ] {
            assert_eq!(parse(short), parse(whole), "{short}");
        }
    }

    #[test]
    fn text_no_openstep_plist_holds_is_refused() {
        for text in [
            r#"{"theme":"dark","size":12}"#,
            r#"{"a": "b", "c": "d"}"#,
            r#"{"a":{"b":[1,2]}}"#,
            r#"{ "a" : 1 }"#,
            "{ a = ; b = \"c\"; d = ; }",
            "{ a = 1/* c */; }",
            "{ a = b c = d }",
            "{ a = b = c; }",
            "{ a, b; }",
            "{ = b; }",
            "{ ; }",
            "{ a }",
            "{ a = (x;y); }",
            "{ a = (x; y = z); }",
            "{ a = b, c; }",
            "{ a = (,x); }",
            "{ a = {b = c;} d = e; }",
            "{ a = b; } c",
            "{ a b; c d; }",
            "{ a \"b\"; }",
            "{ a = b /* c */ d; }",
            "{ a = (x y); }",
            "{ a = (x, y}; }",
            "{ a = { b = c; ); }",
            "{ a = b; } }",
        ] {
            assert!(
                matches!(
                    Plist::parse(text.as_bytes()),
                    Err(ParseFailure::Syntax(detail)) if detail.contains("not expected here")
                ),
                "{text}"
            );
        }
        for text in ["{ a = (x, y,); b = z }", "{ a = (x, y); b = z; }"] {
            let node = Plist::parse(text.as_bytes()).unwrap();
            assert_eq!(node.as_map().unwrap().len(), 2, "{text}");
        }
    }

    #[test]
    fn an_empty_openstep_plist_is_read_however_short() {
        for text in ["{}", "{ }\n", "/* c */ {}", "{} // c"] {
            let node = Plist::parse(text.as_bytes()).unwrap();
            assert!(node.as_map().unwrap().is_empty(), "{text}");
        }
    }

    #[test]
    fn an_openstep_string_that_looks_like_a_comment_is_kept() {
        let text = r#"{ a = "/* \" */"; 'b' = '// "'; c = http://x/*y; "d\\" = z; }"#;
        let node = Plist::parse(text.as_bytes()).unwrap();
        let strings: Vec<(&str, &Node<PlistLeaf>)> = node
            .as_map()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.as_str(), value))
            .collect();
        let string = |text: &str| Node::Leaf(PlistLeaf::String(text.to_owned()));
        assert_eq!(
            strings,
            [
                ("a", &string("/* \" */")),
                ("b", &string("// \"")),
                ("c", &string("http://x/*y")),
                ("d\\", &string("z")),
            ]
        );
    }

    // A string of an OpenStep plist is no XML text.
    #[test]
    fn an_openstep_string_spelling_markup_is_left_alone() {
        let node = Plist::parse(b"{ a = \"<![CDATA[x]]>&b;\"; }").unwrap();
        assert_eq!(
            node.as_map().unwrap()["a"],
            Node::Leaf(PlistLeaf::String("<![CDATA[x]]>&b;".to_string()))
        );
    }

    #[test]
    fn a_closing_tag_in_cdata_or_a_comment_closes_nothing() {
        for rest in [
            "<string><![CDATA[</plist>]]></string></dict>",
            "<string>v</string></dict><!-- </plist> -->",
            "<string>v</string></dict><?p </plist>?>",
        ] {
            let cut = format!("<plist><dict><key>a</key>{rest}");
            assert!(
                matches!(
                    Plist::parse(cut.as_bytes()),
                    Err(ParseFailure::Syntax(detail)) if detail.contains("`</plist>`")
                ),
                "{cut}"
            );
            assert!(Plist::parse(format!("{cut}</plist>").as_bytes()).is_ok());
        }
    }

    #[test]
    fn nesting_is_capped_at_the_container_count() {
        assert!(Plist::parse(deep_xml(PLIST_MAX_DEPTH).as_bytes()).is_ok());
        assert!(matches!(
            Plist::parse(deep_xml(PLIST_MAX_DEPTH + 1).as_bytes()),
            Err(ParseFailure::TooDeep)
        ));
        // Deep enough that walking or dropping the tree would abort the process,
        // so reaching this assertion at all is the thing being tested.
        assert!(matches!(
            Plist::parse(deep_xml(50_000).as_bytes()),
            Err(ParseFailure::TooDeep)
        ));
    }

    #[test]
    fn nesting_through_arrays_is_capped_at_the_container_count_too() {
        let deep_arrays = |depth: usize| {
            format!(
                "<plist version=\"1.0\"><dict><key>a</key>{}<true/>{}</dict></plist>",
                "<array>".repeat(depth),
                "</array>".repeat(depth)
            )
        };
        assert!(Plist::parse(deep_arrays(PLIST_MAX_DEPTH - 1).as_bytes()).is_ok());
        assert!(matches!(
            Plist::parse(deep_arrays(PLIST_MAX_DEPTH).as_bytes()),
            Err(ParseFailure::TooDeep)
        ));
    }

    /// A dictionary exercising every plist scalar type, including the exotic
    /// `Date` and `Data` whose lossless round-trip is the whole point.
    fn sample_plist() -> plist::Value {
        let mut nested = plist::Dictionary::new();
        nested.insert("n".to_string(), pint(7));

        let mut dict = plist::Dictionary::new();
        dict.insert("s".to_string(), plist::Value::String("hi".to_string()));
        dict.insert("b".to_string(), plist::Value::Boolean(true));
        dict.insert("i".to_string(), pint(42));
        dict.insert("big".to_string(), plist::Value::Integer(u64::MAX.into()));
        dict.insert("r".to_string(), plist::Value::Real(2.5));
        dict.insert(
            "arr".to_string(),
            plist::Value::Array(vec![pint(1), plist::Value::String("x".to_string())]),
        );
        dict.insert("nested".to_string(), plist::Value::Dictionary(nested));
        dict.insert(
            "when".to_string(),
            plist::Value::Date(plist::Date::from(
                SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000),
            )),
        );
        dict.insert(
            "blob".to_string(),
            plist::Value::Data(vec![0xde, 0xad, 0xbe, 0xef]),
        );
        plist::Value::Dictionary(dict)
    }

    #[test]
    fn plist_round_trips_through_node_including_date_and_data() {
        let original = sample_plist();
        let back = Plist::encode(&Plist::decode(&original).unwrap());
        assert_eq!(back, original);
    }

    /// A date carrying a sub-second component, as read out of a binary plist
    /// (where dates are `f64` seconds since 2001, so a fraction is the norm).
    fn fractional_date() -> plist::Value {
        plist::Value::Date(plist::Date::from(
            SystemTime::UNIX_EPOCH + Duration::new(1_000_000, 500_000_000),
        ))
    }

    /// A whole run's value path: decode, normalize for the chosen output
    /// encoding (as `read_inputs` does), then serialize.
    fn run_to_bytes(value: &plist::Value, plist_format: PlistFormat) -> Vec<u8> {
        let session = Plist::session(&[], &plist_format);
        let mut node = Plist::decode(value).unwrap();
        if let Some(n) = Plist::normalize_for_run(&node, &session).unwrap() {
            node = n.node;
        }
        let (target, pairing) = (Node::empty_map(), Pairing::default());
        Plist::serialize(&node, &target, &[], &session, &pairing).unwrap()
    }

    #[test]
    fn xml_output_floors_sub_second_dates() {
        let mut d = plist::Dictionary::new();
        d.insert("when".to_string(), fractional_date());
        let xml = run_to_bytes(&plist::Value::Dictionary(d), PlistFormat::Xml);

        let xml = String::from_utf8(xml).unwrap();
        assert!(
            xml.contains("<date>1970-01-12T13:46:40Z</date>"),
            "expected a whole-second date, got:\n{xml}"
        );
    }

    #[test]
    fn xml_output_floors_pre_epoch_dates_toward_the_past() {
        let mut d = plist::Dictionary::new();
        d.insert(
            "when".to_string(),
            plist::Value::Date(plist::Date::from(
                SystemTime::UNIX_EPOCH - Duration::new(1, 500_000_000),
            )),
        );
        let xml = String::from_utf8(run_to_bytes(&plist::Value::Dictionary(d), PlistFormat::Xml))
            .unwrap();
        assert!(
            xml.contains("<date>1969-12-31T23:59:58Z</date>"),
            "expected a floored whole-second date, got:\n{xml}"
        );
    }

    #[test]
    fn xml_output_floors_dates_nested_in_arrays_and_dictionaries() {
        let mut inner = plist::Dictionary::new();
        inner.insert(
            "list".to_string(),
            plist::Value::Array(vec![fractional_date()]),
        );
        let mut d = plist::Dictionary::new();
        d.insert("nested".to_string(), plist::Value::Dictionary(inner));
        let xml = String::from_utf8(run_to_bytes(&plist::Value::Dictionary(d), PlistFormat::Xml))
            .unwrap();
        assert!(
            xml.contains("<date>1970-01-12T13:46:40Z</date>"),
            "nested dates should be floored too, got:\n{xml}"
        );
    }

    #[test]
    fn binary_output_keeps_sub_second_dates() {
        let mut d = plist::Dictionary::new();
        d.insert("when".to_string(), fractional_date());
        let original = plist::Value::Dictionary(d);

        let bytes = run_to_bytes(&original, PlistFormat::Binary);
        assert_eq!(
            plist::Value::from_reader(Cursor::new(bytes)).unwrap(),
            original
        );
    }

    #[test]
    fn uid_round_trips_through_node() {
        let original = plist::Value::Uid(plist::Uid::new(9));
        let node = Plist::decode(&original).unwrap();
        assert_eq!(node, Node::Leaf(PlistLeaf::Uid(9)));
        assert_eq!(Plist::encode(&node), original);
    }

    #[test]
    fn unsigned_above_i64_round_trips_as_uint() {
        let node = Plist::decode(&plist::Value::Integer(u64::MAX.into())).unwrap();
        assert_eq!(node, Node::Leaf(PlistLeaf::Uint(u64::MAX)));
        assert_eq!(Plist::encode(&node), plist::Value::Integer(u64::MAX.into()));
    }

    #[test]
    fn reconcile_merges_and_prunes_plist_nodes() {
        let mut t = plist::Dictionary::new();
        t.insert("a".to_string(), pint(1));
        t.insert("b".to_string(), pint(2));
        t.insert("app".to_string(), plist::Value::Boolean(true));
        let target = Plist::decode(&plist::Value::Dictionary(t)).unwrap();

        let mut d = plist::Dictionary::new();
        d.insert("a".to_string(), pint(9));
        let desired = Plist::decode(&plist::Value::Dictionary(d)).unwrap();

        let mut base = plist::Dictionary::new();
        base.insert("a".to_string(), pint(1));
        base.insert("b".to_string(), pint(2));
        let base = Plist::decode(&plist::Value::Dictionary(base)).unwrap();

        let (merged, _) = reconcile(&target, &desired, Some(&base), &Options::default());
        let m = merged.as_map().unwrap();
        assert_eq!(m.get("a"), Some(&Node::Leaf(PlistLeaf::Int(9)))); // updated
        assert_eq!(m.get("app"), Some(&Node::Leaf(PlistLeaf::Bool(true)))); // app key preserved
        assert!(!m.contains_key("b")); // dropped from desired, unchanged -> pruned
    }

    #[test]
    fn a_binary_plist_is_classified_by_its_magic() {
        assert_eq!(
            CurrentBytes::classify(b"bplist00\x00\x01"),
            CurrentBytes::Binary
        );
    }

    #[test]
    fn nothing_at_all_is_absent() {
        assert_eq!(CurrentBytes::classify(b""), CurrentBytes::Absent);
        assert_eq!(CurrentBytes::classify(b"  \n\t "), CurrentBytes::Absent);
        assert_eq!(CurrentBytes::classify(b"\x0c"), CurrentBytes::Unrecognized);
    }

    #[test]
    fn each_recognized_prologue_is_xml() {
        for opening in [
            &b"<?xml version=\"1.0\"?>"[..],
            &b"<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"\">"[..],
            &b"<plist version=\"1.0\"><dict/></plist>"[..],
        ] {
            assert_eq!(CurrentBytes::classify(opening), CurrentBytes::Xml);
        }
    }

    #[test]
    fn a_byte_order_mark_and_leading_whitespace_are_skipped() {
        assert_eq!(
            CurrentBytes::classify(b"\xef\xbb\xbf\n  <?xml version=\"1.0\"?>"),
            CurrentBytes::Xml
        );
    }

    #[test]
    fn a_comment_before_the_declaration_is_still_xml() {
        assert_eq!(
            CurrentBytes::classify(
                b"<!-- generated by something -->\n<?xml version=\"1.0\"?>\n<plist/>"
            ),
            CurrentBytes::Xml
        );
    }

    #[test]
    fn a_processing_instruction_before_the_declaration_is_still_xml() {
        // The target must not begin `xml`, or the prologue check matches it as a
        // prefix and the skip this is testing never runs.
        assert_eq!(
            CurrentBytes::classify(b"<?php echo 1; ?>\n<plist version=\"1.0\"/>"),
            CurrentBytes::Xml
        );
    }

    #[test]
    fn comments_and_instructions_are_skipped_until_a_prologue_is_found() {
        assert_eq!(
            CurrentBytes::classify(
                b"<!-- one --> <?pi a?>\n<!-- two -->\n<!DOCTYPE plist PUBLIC \"\" \"\">"
            ),
            CurrentBytes::Xml
        );
    }

    #[test]
    fn a_comment_body_holding_a_prologue_does_not_end_the_comment_early() {
        assert_eq!(
            CurrentBytes::classify(b"<!-- <?xml version=\"1.0\"?> --> <plist/>"),
            CurrentBytes::Xml
        );
        assert_eq!(
            CurrentBytes::classify(b"<!-- <?xml version=\"1.0\"?> -->"),
            CurrentBytes::Unrecognized
        );
    }

    #[test]
    fn an_unterminated_comment_or_instruction_is_unrecognized() {
        assert_eq!(
            CurrentBytes::classify(b"<!-- never closed <plist/>"),
            CurrentBytes::Unrecognized
        );
        assert_eq!(
            CurrentBytes::classify(b"<?pi never closed <plist/>"),
            CurrentBytes::Unrecognized
        );
    }

    #[test]
    fn anything_else_is_unrecognized() {
        assert_eq!(CurrentBytes::classify(b"hello"), CurrentBytes::Unrecognized);
        assert_eq!(
            CurrentBytes::classify(b"<html>"),
            CurrentBytes::Unrecognized
        );
    }

    #[test]
    fn the_refusal_blames_the_target_only_when_the_target_is_to_blame() {
        let refusal = |current| {
            Error::PlistXmlUnrepresentable {
                path: "k".to_string(),
                character: '\u{1b}',
                current,
            }
            .to_string()
        };

        // `Unrecognized` is not reachable through a run today -- an unreadable
        // TARGET is refused before the write is judged -- so this is the only
        // place its wording is exercised.
        assert!(refusal(CurrentBytes::Unrecognized).contains("not recognized as an XML plist"));
        assert!(refusal(CurrentBytes::Binary).contains("binary plist"));
        for blameless in [CurrentBytes::Absent, CurrentBytes::Xml] {
            let message = refusal(blameless);
            assert!(message.contains("U+001B"), "got: {message}");
            assert!(
                !message.contains("not recognized") && !message.contains("binary plist"),
                "{blameless:?} was blamed for the value: {message}"
            );
        }
    }

    #[test]
    fn only_the_binary_magic_changes_the_encoding_a_follow_run_writes() {
        let writes_xml =
            |bytes: &[u8]| Plist::session(bytes, &PlistFormat::Follow).encoding == Encoding::Xml;
        assert!(writes_xml(b"<!-- c -->\n<?xml version=\"1.0\"?>"));
        assert!(writes_xml(b""));
        assert!(writes_xml(b"hello"));
        assert!(!writes_xml(b"bplist00"));
    }

    #[test]
    fn every_nan_is_one_value() {
        // A sound `Eq` needs NaN to equal itself, and set-union's `HashSet` needs
        // equal values to hash alike, whatever the NaN's sign or payload bits.
        use std::hash::{DefaultHasher, Hasher};
        let hash = |leaf: &PlistLeaf| {
            let mut hasher = DefaultHasher::new();
            leaf.hash(&mut hasher);
            hasher.finish()
        };
        let nan = PlistLeaf::Float(CanonicalF64(f64::NAN));
        for other in [-f64::NAN, f64::from_bits(0x7ff8_0000_0000_0001)] {
            let other = PlistLeaf::Float(CanonicalF64(other));
            assert_eq!(nan, other);
            assert_eq!(hash(&nan), hash(&other));
        }
        // ... without making anything else equal.
        assert_ne!(nan, PlistLeaf::Float(CanonicalF64(0.0)));
        assert_ne!(
            PlistLeaf::Float(CanonicalF64(1.0)),
            PlistLeaf::Float(CanonicalF64(2.0))
        );
    }

    #[test]
    fn a_date_renders_in_rfc_3339_or_as_seconds_from_the_epoch() {
        let at = |time| PlistLeaf::Date(plist::Date::from(time));
        let after = SystemTime::UNIX_EPOCH + Duration::new(253_402_300_800, 5);
        let before = SystemTime::UNIX_EPOCH - Duration::new(62_167_219_201, 5);
        assert_eq!(
            at(after).to_string(),
            "<date 253402300800.000000005s after 1970>"
        );
        assert_eq!(
            at(before).to_string(),
            "<date 62167219201.000000005s before 1970>"
        );
        assert_eq!(
            format!("{:?}", at(after)),
            "Date(253402300800.000000005s after 1970)"
        );
        assert_eq!(
            at(SystemTime::UNIX_EPOCH + Duration::new(1_000_000, 500_000_000)).to_string(),
            "<date 1970-01-12T13:46:40.5Z>"
        );
    }
}
