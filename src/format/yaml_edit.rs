//! Comment-preserving YAML writer.
//!
//! Instead of re-emitting the reconciled tree (which would drop comments), this
//! applies the result onto the *original file text* as minimal byte-span edits,
//! leaving every untouched region -- comments, blank lines, quoting, indentation
//! -- byte-for-byte intact. saphyr's `MarkedYaml` gives the span of each key and
//! value; we splice only the changed ranges.
//!
//! Safety: a wrong edit would corrupt a user's config, so the edited text is
//! **re-parsed and refused unless it parses back to exactly the reconciled
//! `result`** (by [`EditsInPlace::reads_back`](super::EditsInPlace::reads_back),
//! which [`write_in_place`](super::write_in_place) runs on every edit). Any edit
//! we can't make correctly aborts the write.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use indexmap::IndexMap;
use saphyr::{LoadableYamlNode, MarkedYaml, Marker, Yaml, YamlData};

use super::yaml::{
    emit_without_marker, key_string, read_key, reads_as_plain_key, yaml_string, KeyKind, YamlLeaf,
    MAX_IMPLICIT_KEY_CHARS,
};
use super::{mostly_crlf, Format, Yaml as YamlCodec};
use crate::error::{Error, Refusal};
use crate::value::Node;
use crate::warning::{DiagnosticPath, Step};

/// Apply `result` onto the original YAML `text`, which parsed to `target`,
/// preserving comments/formatting on untouched regions. Returns
/// `Err(Error::UnsafeEdit)` (caller must not write) when the document can't be
/// edited safely. The caller checks that the edited text reads back as `result`.
pub(super) fn edit(
    text: &str,
    target: &Node<YamlLeaf>,
    result: &Node<YamlLeaf>,
) -> Result<String, Error> {
    let result_map = result
        .as_map()
        .ok_or_else(|| refuse("the result is not a mapping"))?;
    let target_map = target
        .as_map()
        .ok_or_else(|| refuse("the target is not a mapping"))?;

    // Anything unsupported refuses here.
    let marked = MarkedYaml::load_from_str(text)
        .map_err(|_| refuse("the target's spans could not be read"))?;
    let mut edits = Vec::new();
    match marked.as_slice() {
        [root] if !root.data.is_null() && target_map.is_empty() => {
            let offsets = ByteOffsets::new(text);
            edits.extend(fill_empty_root(root, text, &offsets, result_map)?);
        }
        [root] if !root.data.is_null() => {
            let offsets = ByteOffsets::new(text);
            let mut walk = Walk::default();
            diff_map(target_map, result_map, root, text, &offsets, &mut walk)?;
            edits = walk.edits;
        }
        [] | [_] => edits.extend(append_to_empty(text, result_map)),
        _ => return Err(refuse("the target holds more than one document")),
    }
    let newline = if mostly_crlf(text) { "\r\n" } else { "\n" };
    if newline == "\r\n" {
        for edit in &mut edits {
            edit.text = edit.text.replace('\n', "\r\n");
        }
    }

    let mut out = splice(text, edits).ok_or_else(|| refuse(SHARED_LINE))?;
    if result_map.is_empty() && !target_map.is_empty() && holds_no_node(&out) {
        // The line helpers split only on LF, so in a file broken by bare CRs a
        // removal can swallow comments; the round-trip cannot see them, and the
        // `{}` would make the over-deletion parse.
        if text.replace("\r\n", "").contains('\r') {
            return Err(refuse(
                "pruning every key of a file with bare carriage returns could take its \
                 comments with it",
            ));
        }
        out = with_empty_mapping(&out, newline);
    }
    Ok(out)
}

/// Why two edits of one line refuse: the second would rewrite text the first
/// already rewrites.
const SHARED_LINE: &str = "an entry shares a line with another entry this run rewrites";

fn refuse(why: &'static str) -> Error {
    Error::UnsafeEdit {
        kind: YamlCodec::KIND,
        refusal: Refusal::because(why),
    }
}

/// The refusal `why`, at `key` under `path`.
fn refuse_at(why: &'static str, path: &DiagnosticPath, key: &str) -> Error {
    let mut at = path.clone();
    at.push(Step::Key(key.to_string()));
    Error::UnsafeEdit {
        kind: YamlCodec::KIND,
        refusal: Refusal::because(why).at(at),
    }
}

/// Whether saphyr loads no node from `text`, or a single null one: what is left
/// of a mapping once a prune removes every key is then only whitespace,
/// comments, directives and document markers. Most YAML loaders read such a
/// file as null, not as an empty mapping, so the prune writes an explicit `{}`.
fn holds_no_node(text: &str) -> bool {
    match MarkedYaml::load_from_str(text).as_deref() {
        Ok([]) => true,
        Ok([document]) => document.data.is_null(),
        _ => false,
    }
}

/// `out`, which holds no node, with `{}` written on a line of its own: before
/// the first document-end `...`, which libyaml loaders refuse to see a node
/// after, or else after everything the file keeps. A blank `out` becomes just
/// `{}`, as the canonical writer gives for an empty mapping.
fn with_empty_mapping(out: &str, newline: &str) -> String {
    let empty_mapping = format!("{{}}{newline}");
    if out.trim().is_empty() {
        return empty_mapping;
    }
    let mut line_start = 0;
    for line in out.split_inclusive('\n') {
        let after_marker = line.strip_prefix("...");
        if after_marker.is_some_and(|rest| rest.trim().is_empty() || rest.starts_with([' ', '\t']))
        {
            return format!(
                "{}{empty_mapping}{}",
                &out[..line_start],
                &out[line_start..]
            );
        }
        line_start += line.len();
    }
    let separator = if out.ends_with('\n') { "" } else { newline };
    format!("{out}{separator}{empty_mapping}")
}

/// A byte-range replacement in the original text.
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

/// `text` with every edit made, or `None` when an edit ends before it starts or
/// two edits overlap. Insertions at one offset keep the order they were pushed
/// in, so a nested mapping's addition, pushed before its parent's, lands above
/// it; `sort_by_key` is stable.
fn splice(text: &str, mut edits: Vec<Edit>) -> Option<String> {
    edits.sort_by_key(|e| (e.start, e.end));
    if edits.iter().any(|e| e.start > e.end)
        || edits.windows(2).any(|pair| pair[0].end > pair[1].start)
    {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut copied_to = 0;
    for e in &edits {
        out.push_str(&text[copied_to..e.start]);
        out.push_str(&e.text);
        copied_to = e.end;
    }
    out.push_str(&text[copied_to..]);
    Some(out)
}

/// The edit that appends every entry of `rmap` to `text`, a target holding no
/// node (comments only, or a bare `---`); `None` when `rmap` is empty.
fn append_to_empty(text: &str, rmap: &IndexMap<String, Node<YamlLeaf>>) -> Option<Edit> {
    if rmap.is_empty() {
        return None;
    }
    let mut insert = if text.ends_with('\n') {
        String::new()
    } else {
        String::from("\n")
    };
    for (key, value) in rmap {
        insert.push_str(&emit_entry(key, value, 0, &KeySpellings::default()));
        insert.push('\n');
    }
    Some(Edit {
        start: text.len(),
        end: text.len(),
        text: insert,
    })
}

/// The edit that replaces `root`, an empty mapping such as the `{}` a prune of
/// every key writes, with every entry of `rmap` as a block mapping; `None` when
/// `rmap` is empty. `diff_map` cannot add to it, having no entry to add after.
/// The entries start at column 0; after a `---`, anchor or tag on the same line
/// they start on the next one, so the marker stays on the mapping rather than
/// its first key.
fn fill_empty_root(
    root: &MarkedYaml,
    src: &str,
    offsets: &ByteOffsets,
    rmap: &IndexMap<String, Node<YamlLeaf>>,
) -> Result<Option<Edit>, Error> {
    if rmap.is_empty() {
        return Ok(None);
    }
    let outside = || refuse("a span lies outside the text");
    let start = offsets.of(root.span.start).ok_or_else(outside)?;
    let end = content_end(root, src, offsets).ok_or_else(outside)?;
    let entries: Vec<String> = rmap
        .iter()
        .map(|(key, value)| emit_entry(key, value, 0, &KeySpellings::default()))
        .collect();
    let line_start = offsets.line_start(start);
    let marker = src[line_start..start].trim_end_matches([' ', '\t']);
    let (start, lead) = if marker.is_empty() {
        (line_start, "")
    } else {
        (line_start + marker.len(), "\n")
    };
    Ok(Some(Edit {
        start,
        end,
        text: format!("{lead}{}", entries.join("\n")),
    }))
}

/// The byte offsets of a text's chars (plus its length) and of its line feeds.
///
/// saphyr's `Marker::index` counts chars, though its doc says bytes, so every
/// marker is translated here before it is used to slice the text. The line
/// feeds find a line's bounds without scanning the line: every entry of a flow
/// mapping written on one line asks for the bounds of that same line.
struct ByteOffsets {
    chars: Vec<usize>,
    line_feeds: Vec<usize>,
}

impl ByteOffsets {
    fn new(text: &str) -> Self {
        Self {
            chars: text
                .char_indices()
                .map(|(byte, _)| byte)
                .chain([text.len()])
                .collect(),
            line_feeds: text.match_indices('\n').map(|(byte, _)| byte).collect(),
        }
    }

    fn of(&self, marker: Marker) -> Option<usize> {
        self.chars.get(marker.index()).copied()
    }

    /// Byte index of the start of the line containing `idx`.
    fn line_start(&self, idx: usize) -> usize {
        let feeds_before = self.line_feeds.partition_point(|&feed| feed < idx);
        feeds_before
            .checked_sub(1)
            .map_or(0, |last| self.line_feeds[last] + 1)
    }

    /// Byte index past the newline ending the line containing `idx` (or EOF).
    fn line_end(&self, idx: usize) -> usize {
        let feeds_before = self.line_feeds.partition_point(|&feed| feed < idx);
        match self.line_feeds.get(feeds_before) {
            Some(feed) => feed + 1,
            None => self.chars[self.chars.len() - 1],
        }
    }
}

/// One entry of a marked mapping, with its spans as byte offsets into the text.
struct MarkedEntry<'a> {
    key: String,
    /// What the key is: a string, or a number or bool named as one.
    key_kind: KeyKind,
    key_start: usize,
    key_end: usize,
    value: &'a MarkedYaml<'a>,
    value_start: usize,
    value_end: usize,
    /// Just past the entry's last content, as [`entry_content_end`] finds it.
    content_end: usize,
    /// Where the entry's text ends: past its last line of content, including a
    /// block scalar's trailing blank lines.
    end: usize,
    /// `end`, plus the comment lines after a block collection that are indented
    /// under its key.
    end_with_comments: usize,
}

/// Ordered entries of a marked mapping, each named by [`key_string`] as the
/// reader names it, or `None` if the node is not a mapping of scalar keys or a
/// marker lies outside the text.
fn marked_entries<'a>(
    node: &'a MarkedYaml<'a>,
    src: &str,
    offsets: &ByteOffsets,
) -> Option<Vec<MarkedEntry<'a>>> {
    let YamlData::Mapping(m) = &node.data else {
        return None;
    };
    let mut out = Vec::with_capacity(m.len());
    for (k, v) in m {
        let YamlData::Value(scalar) = &k.data else {
            return None;
        };
        let key = key_string(scalar).ok()?;
        let key_kind = KeyKind::of(scalar);
        let key_start = offsets.of(k.span.start)?;
        let content_end = entry_content_end(k, v, src, offsets)?;
        let end = line_after(src, offsets, content_end);
        let end_with_comments = if is_block_collection(v, src, offsets)? {
            past_indented_comments(src, offsets, key_start, end)
        } else {
            end
        };
        out.push(MarkedEntry {
            key,
            key_kind,
            key_start,
            key_end: offsets.of(k.span.end)?,
            value: v,
            value_start: offsets.of(v.span.start)?,
            value_end: offsets.of(v.span.end)?,
            content_end,
            end,
            end_with_comments,
        });
    }
    Some(out)
}

/// Byte offset just past the last content of the entry `key: value`, or `None`
/// if a marker lies outside the text.
fn entry_content_end(
    key: &MarkedYaml,
    value: &MarkedYaml,
    src: &str,
    offsets: &ByteOffsets,
) -> Option<usize> {
    if is_empty_leaf(value, src, offsets) {
        empty_value_end(key, value, src, offsets)
    } else {
        content_end(value, src, offsets)
    }
}

/// Byte offset just past the last content of `node`, or `None` if a marker lies
/// outside the text. A block collection's own span runs on to the next token,
/// past any comments and blank lines in between, so its end is taken from its
/// deepest last child instead. A flow collection ends at its closing bracket,
/// which [`closing_bracket`] finds past a trailing comma. An alias to a
/// collection ends with its own `*name`, not at its children.
fn content_end(node: &MarkedYaml, src: &str, offsets: &ByteOffsets) -> Option<usize> {
    let mut node = node;
    loop {
        let span_end = offsets.of(node.span.end)?;
        if is_collection_alias(node) {
            return Some(span_end);
        }
        if let Some(close) = closing_bracket(node, src, offsets) {
            return Some(close + 1);
        }
        node = match &node.data {
            YamlData::Mapping(m) => match m.iter().next_back() {
                Some((key, value)) if is_empty_leaf(value, src, offsets) => {
                    return empty_value_end(key, value, src, offsets)
                }
                Some((_, value)) => value,
                None => return Some(span_end),
            },
            YamlData::Sequence(items) => match items.last() {
                Some(item) if is_empty_leaf(item, src, offsets) => {
                    return Some(back_over_comments(
                        src,
                        offsets,
                        offsets.of(item.span.start)?,
                    ))
                }
                Some(item) => item,
                None => return Some(span_end),
            },
            _ => return Some(span_end),
        };
    }
}

/// Byte offset just past the last token of the entry `key: value`, whose value
/// has no text of its own (`k:`, `k: !!str`, `k: &a`, `? k`, `{k, ...}`), or
/// `None` if a marker lies outside the text. When the entry has its own `:`
/// with nothing after it (`k:`, or a bare `:` line), saphyr puts the value's
/// span on that `:`, which ends the entry. Otherwise the span can start at the
/// next token, past comments, so it backs up over them but not above the key;
/// in a flow mapping that token is the `,` or bracket after the entry, and the
/// spaces before it are not the entry's either.
fn empty_value_end(
    key: &MarkedYaml,
    value: &MarkedYaml,
    src: &str,
    offsets: &ByteOffsets,
) -> Option<usize> {
    let key_end = offsets.of(key.span.end)?;
    let value_pos = offsets.of(value.span.start)?;
    if is_bare_colon(src, key_end, value_pos) {
        return Some(value_pos + 1);
    }
    let mut end = back_over_comments(src, offsets, value_pos);
    if src[end..].starts_with(FLOW_INDICATORS) {
        end = src[..end].trim_end_matches([' ', '\t']).len();
    }
    Some(key_end.max(end))
}

/// The characters that open and close flow collections and separate their
/// entries. No anchor or tag shorthand, and no plain scalar's first character,
/// can be one of them.
const FLOW_INDICATORS: [char; 5] = [',', '[', ']', '{', '}'];

/// Whether `src` holds at `colon` a `:` followed by whitespace or the end of
/// the text, the indicator saphyr puts an empty value's span on, for the key
/// that ends at `key_end`. On the key's own line a flow indicator may follow it
/// too (`{k:}`); on a later line that would be a key starting with `:` (`:,x`).
fn is_bare_colon(src: &str, key_end: usize, colon: usize) -> bool {
    let mut chars = src[colon..].chars();
    let on_the_keys_line = src
        .get(key_end..colon)
        .is_some_and(|between| !between.contains(['\r', '\n']));
    chars.next() == Some(':')
        && chars.next().is_none_or(|next| {
            next.is_whitespace() || (on_the_keys_line && FLOW_INDICATORS.contains(&next))
        })
}

/// Whether `node` is a scalar, tag or anchor with no text of its own. saphyr
/// gives most such values an empty span, but in a flow mapping one after an
/// anchor or tag (`{k: &a , ...}`), or after a key with no `:` (`{k, ...}`),
/// gets a span that starts on the `,` or bracket after it.
fn is_empty_leaf(node: &MarkedYaml, src: &str, offsets: &ByteOffsets) -> bool {
    !matches!(node.data, YamlData::Mapping(_) | YamlData::Sequence(_))
        && (node.span.start == node.span.end
            || offsets
                .of(node.span.start)
                .is_some_and(|start| src[start..].starts_with(FLOW_INDICATORS)))
}

/// Whether `node` is an alias (`*name`) to a non-empty mapping or sequence.
/// saphyr gives such an alias its own span but copies the anchored node's
/// children with theirs, so its first child starts before it does.
fn is_collection_alias(node: &MarkedYaml) -> bool {
    let first_child = match &node.data {
        YamlData::Mapping(m) => m.iter().next().map(|(key, _)| key),
        YamlData::Sequence(items) => items.first(),
        _ => None,
    };
    first_child.is_some_and(|child| child.span.start.index() < node.span.start.index())
}

/// Whether `node` is a block mapping or sequence written out in place (not an
/// alias to one), or `None` if a marker lies outside the text.
fn is_block_collection(node: &MarkedYaml, src: &str, offsets: &ByteOffsets) -> Option<bool> {
    if !matches!(node.data, YamlData::Mapping(_) | YamlData::Sequence(_))
        || is_collection_alias(node)
    {
        return Some(false);
    }
    let span_end = offsets.of(node.span.end)?;
    Some(!src[span_end..].starts_with(['}', ']']))
}

/// For an empty value, whose span saphyr may place at the next token: when only
/// spaces or a comment precede `pos` on its line, the start of the earliest of
/// the blank or comment-only lines ending there; otherwise `pos`. The walk ends
/// on an empty sequence item's own `-` line, which is never blank or a comment.
fn back_over_comments(src: &str, offsets: &ByteOffsets, pos: usize) -> usize {
    let mut start = offsets.line_start(pos);
    let before = src[start..pos].trim();
    if !(before.is_empty() || before.starts_with('#')) {
        return pos;
    }
    while let Some(previous) = start.checked_sub(1).map(|i| offsets.line_start(i)) {
        let body = src[previous..start].trim();
        if !(body.is_empty() || body.starts_with('#')) {
            break;
        }
        start = previous;
    }
    start
}

/// Byte offset just past the line that `content_end` ends. A block scalar ends
/// after the indentation of the line that follows it, so a `content_end` with
/// only spaces before it on its line ends where that line starts.
fn line_after(src: &str, offsets: &ByteOffsets, content_end: usize) -> usize {
    let start = offsets.line_start(content_end);
    if src[start..content_end].bytes().all(|b| b == b' ') {
        start
    } else {
        offsets.line_end(content_end)
    }
}

/// `end`, moved past the comment lines that directly follow it and are indented
/// deeper than the entry whose key starts at `key_start`.
fn past_indented_comments(src: &str, offsets: &ByteOffsets, key_start: usize, end: usize) -> usize {
    let indent = entry_indent(src, offsets, key_start);
    let mut end = end;
    loop {
        let next = offsets.line_end(end);
        let line = &src[end..next];
        let body = line.trim_start_matches(' ');
        if !body.starts_with('#') || line.len() - body.len() <= indent {
            return end;
        }
        end = next;
    }
}

/// Byte offset of the closing bracket of `node`, a mapping or sequence, when it
/// is written in flow form, or `None`. saphyr ends a flow collection's span at
/// its bracket, or a flow mapping's at a trailing comma, which whitespace, line
/// breaks and comments may then separate from the bracket. An alias to a
/// collection opens with its `*`, not a bracket, and its span can end at the
/// bracket of the collection holding it.
fn closing_bracket(node: &MarkedYaml, src: &str, offsets: &ByteOffsets) -> Option<usize> {
    let (open, close) = match node.data {
        YamlData::Mapping(_) => ('{', '}'),
        YamlData::Sequence(_) => ('[', ']'),
        _ => return None,
    };
    if !src[offsets.of(node.span.start)?..].starts_with(open) {
        return None;
    }
    let rest = &src[offsets.of(node.span.end)?..];
    let rest = rest.strip_prefix(',').map_or(rest, |after_comma| {
        let mut after_comma = after_comma.trim_start();
        while after_comma.starts_with('#') {
            after_comma = after_comma
                .split_once('\n')
                .map_or("", |(_, next)| next)
                .trim_start();
        }
        after_comma
    });
    rest.starts_with(close).then(|| src.len() - rest.len())
}

/// Whether `node` is a mapping written in flow form, `{...}`.
fn is_flow_mapping(node: &MarkedYaml, src: &str, offsets: &ByteOffsets) -> bool {
    matches!(node.data, YamlData::Mapping(_))
        && offsets
            .of(node.span.start)
            .is_some_and(|start| src[start..].starts_with('{'))
}

/// Whether `node` is a mapping or sequence written in flow form (`{a: 1}`,
/// `[]`) rather than as an alias to one.
fn is_flow_collection(node: &MarkedYaml, src: &str, offsets: &ByteOffsets) -> bool {
    closing_bracket(node, src, offsets).is_some()
}

/// Whether `old` is an empty mapping or sequence that `new` fills.
fn fills_an_empty_collection(old: &Node<YamlLeaf>, new: &Node<YamlLeaf>) -> bool {
    let is_empty = |node: &Node<YamlLeaf>| match node {
        Node::Map(map) => Some(map.is_empty()),
        Node::Array(items) => Some(items.is_empty()),
        Node::Leaf(_) => None,
    };
    is_empty(old) == Some(true) && is_empty(new) == Some(false)
}

/// Where a new scalar goes in place of an entry's scalar value: the byte range
/// it replaces, with the text that has to come before and after it there.
struct ScalarSlot<'a> {
    start: usize,
    end: usize,
    before: String,
    after: &'a str,
}

impl<'a> ScalarSlot<'a> {
    /// The slot of `entry`'s value, or `None` when the entry has to be
    /// re-rendered whole instead. saphyr's value span is the slot for most
    /// scalars. It is not for these, and the slot keeps a comment on the line:
    ///
    /// - A tag would retype the new value (`k: !!str 5`), so the slot starts at
    ///   the tag when the value follows it on its line. An anchor before it
    ///   stays.
    /// - An empty value (`k:`, `k: # c`, `k: &a`, `k: !!str`, `k: |`) has no
    ///   text of its own (see [`is_empty_leaf`]). The new value goes after the
    ///   `:`, over any anchor, tag or header there, and so does one for a block
    ///   scalar whose content is blank. An explicit `? k` with no `:` gets a
    ///   `: value` line of its own below the key, and a key with no `:` in a
    ///   flow mapping (`{k, ...}`) gets `: value` right after it.
    /// - A block scalar's span starts at its first line of content, below the
    ///   `|` or `>` header, and runs on past any blank lines after its last.
    ///   The slot runs from the header (or a tag before it) to the end of that
    ///   last line, and keeps whatever follows the header on its line.
    fn of(entry: &MarkedEntry, src: &'a str, offsets: &ByteOffsets) -> Option<Self> {
        let (start, end) = (entry.value_start, entry.value_end);
        let properties = ValueProperties::after(src, entry.key_end);
        if is_empty_leaf(entry.value, src, offsets) {
            let Some(properties) = properties else {
                if src[entry.key_end..]
                    .trim_start()
                    .starts_with(FLOW_INDICATORS)
                {
                    return Some(ScalarSlot {
                        start: entry.key_end,
                        end: entry.key_end,
                        before: ": ".to_string(),
                        after: "",
                    });
                }
                return Some(Self::on_a_line_below(entry, src, offsets));
            };
            return Some(ScalarSlot {
                start: properties.colon_end,
                end: properties.end,
                before: " ".to_string(),
                after: "",
            });
        }
        let Some(properties) = properties else {
            return Some(ScalarSlot {
                start,
                end,
                before: String::new(),
                after: "",
            });
        };
        let Some(header) = properties.header else {
            let tag_on_the_value_line = properties
                .retyping_start
                .filter(|&tag| !src[tag..start].contains(['\r', '\n']));
            return Some(ScalarSlot {
                start: tag_on_the_value_line.unwrap_or(start),
                end,
                before: String::new(),
                after: "",
            });
        };
        let content = src[start..end].trim_end_matches([' ', '\t', '\r', '\n']);
        if content.is_empty() {
            return Some(ScalarSlot {
                start: properties.colon_end,
                end: properties.end,
                before: " ".to_string(),
                after: "",
            });
        }
        let header_line_end = header + src[header..].find(['\r', '\n'])?;
        Some(ScalarSlot {
            start: properties.retyping_start.unwrap_or(header),
            end: start + content.len(),
            before: String::new(),
            after: &src[properties.end..header_line_end],
        })
    }

    /// The slot for the value of an explicit `? key` written with no `:`: a
    /// line of its own after the key's line, at the `?`'s indent.
    fn on_a_line_below(entry: &MarkedEntry, src: &str, offsets: &ByteOffsets) -> Self {
        let at = offsets.line_end(entry.key_end);
        let indent = " ".repeat(entry_indent(src, offsets, entry.key_start));
        let (before, after) = if src[..at].ends_with('\n') {
            (format!("{indent}: "), "\n")
        } else {
            (format!("\n{indent}: "), "")
        };
        ScalarSlot {
            start: at,
            end: at,
            before,
            after,
        }
    }

    fn holding(&self, value: &str) -> Edit {
        Edit {
            start: self.start,
            end: self.end,
            text: format!("{}{value}{}", self.before, self.after),
        }
    }
}

/// What follows an entry's key up to its value's text: the `:` indicator, maybe
/// on a line of its own after an explicit key and any comments, then on its
/// line any anchors and tags and a block scalar header.
struct ValueProperties {
    /// Just past the `:`.
    colon_end: usize,
    /// Where the first tag or block scalar header starts: what a new value must
    /// not be written after.
    retyping_start: Option<usize>,
    /// Where the `|` or `>` header starts, when the value is a block scalar.
    header: Option<usize>,
    /// Just past the last anchor, tag or header.
    end: usize,
}

impl ValueProperties {
    /// The properties after a key that ends at `key_end`, or `None` when no `:`
    /// followed by whitespace comes next.
    fn after(src: &str, key_end: usize) -> Option<Self> {
        let mut rest = src[key_end..].trim_start();
        while rest.starts_with('#') {
            rest = rest
                .split_once('\n')
                .map_or("", |(_, next)| next)
                .trim_start();
        }
        let colon = src.len() - rest.len();
        if !is_bare_colon(src, key_end, colon) {
            return None;
        }
        let colon_end = colon + 1;
        let (mut retyping_start, mut header, mut end) = (None, None, colon_end);
        while header.is_none() {
            let rest = &src[end..];
            let token = rest.trim_start_matches([' ', '\t']);
            if !token.starts_with(['&', '!', '|', '>']) {
                break;
            }
            let token_start = end + rest.len() - token.len();
            if !token.starts_with('&') {
                retyping_start.get_or_insert(token_start);
            }
            if token.starts_with(['|', '>']) {
                header = Some(token_start);
            }
            let token_len =
                token.find(|c: char| c.is_ascii_whitespace() || FLOW_INDICATORS.contains(&c));
            end = token_start + token_len.unwrap_or(token.len());
        }
        Some(ValueProperties {
            colon_end,
            retyping_start,
            header,
            end,
        })
    }
}

/// What [`diff_map`] gathers as it walks the target: the edits, where each
/// removal or re-render starts, and the key path of the mapping it is in.
#[derive(Default)]
struct Walk {
    edits: Vec<Edit>,
    line_edit_starts: HashSet<usize>,
    path: DiagnosticPath,
    /// Whether an addition already puts a line break at the end of a text
    /// that has none there.
    final_line_break: bool,
    /// The text's [`scalar_tags`], read once some key's tag is asked about.
    key_tags: OnceCell<HashMap<usize, bool>>,
}

impl Walk {
    fn key_tags(&self, src: &str, offsets: &ByteOffsets) -> &HashMap<usize, bool> {
        self.key_tags.get_or_init(|| scalar_tags(src, offsets))
    }
}

/// Diff `tmap` to `rmap` for one mapping (whose marked node is `node`), pushing
/// edits. Recurses into mappings non-empty on both sides. A block mapping the
/// result empties, or an empty `{}` it fills, is re-rendered whole: deleting
/// its last entry would leave `key:`, which reads as null, and an empty `{}`
/// has no entry to add after.
/// In a flow mapping, where a block entry would not parse, any other changed
/// value is written in flow form over the slot a scalar would take, run on to
/// the closing bracket when the old value is a flow collection. So is a value
/// that was a flow collection in a block mapping, which keeps an anchor before
/// it and a comment after it, unless it was an empty `{}` or `[]` the result
/// fills: that is re-rendered as a block, since `{}` is how an emptied block
/// mapping is written.
///
/// `walk.line_edit_starts` holds where every removal or re-render in a block
/// mapping made so far starts. Each runs from its line's start past its key,
/// so two that start together overlap, which [`splice`] refuses; the second
/// refuses at once: on a long line, the edits that would follow it each cost
/// as much as the line. A flow mapping's removals take ranges of their own
/// (see [`FlowMapping::removals`]), which never share a start.
fn diff_map(
    tmap: &IndexMap<String, Node<YamlLeaf>>,
    rmap: &IndexMap<String, Node<YamlLeaf>>,
    node: &MarkedYaml,
    src: &str,
    offsets: &ByteOffsets,
    walk: &mut Walk,
) -> Result<(), Error> {
    let entries = marked_entries(node, src, offsets).ok_or_else(|| Error::UnsafeEdit {
        kind: YamlCodec::KIND,
        refusal: Refusal::because("a key is not a plain string, or a span lies outside the text")
            .at(walk.path.clone()),
    })?;
    let mut by_key: HashMap<&str, &MarkedEntry> = HashMap::with_capacity(entries.len());
    for entry in &entries {
        by_key.entry(&entry.key).or_insert(entry);
    }
    let find = |key: &str| by_key.get(key).copied();
    let flow = closing_bracket(node, src, offsets)
        .zip(offsets.of(node.span.start))
        .map(|(close, open)| FlowMapping {
            starts: flow_entry_starts(&entries, open, src),
            open,
            close,
        });
    let missing = |key: &str, path: &DiagnosticPath| {
        refuse_at("the key has no entry in the target's text", path, key)
    };
    let push_line_edit = |edit: Edit, walk: &mut Walk| {
        if !walk.line_edit_starts.insert(edit.start) {
            return false;
        }
        walk.edits.push(edit);
        true
    };

    // Removed keys: in a block mapping, the entry's whole lines; in a flow
    // mapping, see `FlowMapping::removals`.
    for (k, _) in tmap {
        if !rmap.contains_key(k) {
            let entry = find(k).ok_or_else(|| missing(k, &walk.path))?;
            if flow.is_some() {
                continue;
            }
            let removal = Edit {
                start: offsets.line_start(entry.key_start),
                end: entry.end_with_comments,
                text: String::new(),
            };
            if !push_line_edit(removal, walk) {
                return Err(refuse_at(SHARED_LINE, &walk.path, k));
            }
        }
    }
    let flow_removals = match &flow {
        Some(flow) => flow
            .removals(&entries, rmap, src, offsets)
            .map_err(|(why, key)| refuse_at(why, &walk.path, key))?,
        None => Vec::new(),
    };
    walk.edits.extend(flow_removals.iter().map(|removal| Edit {
        start: removal.start,
        end: removal.end,
        text: String::new(),
    }));

    // Changed / recursed keys.
    for (k, rv) in rmap {
        let Some(tv) = tmap.get(k) else { continue };
        let entry = find(k).ok_or_else(|| missing(k, &walk.path))?;
        let rewritten = tv != rv
            && !matches!((tv, rv), (Node::Map(tc), Node::Map(rc)) if !tc.is_empty() && !rc.is_empty());
        let keys = if rewritten {
            KeySpellings::of(entry.value, src, offsets, walk.key_tags(src, offsets))
        } else {
            KeySpellings::default()
        };
        if rewritten && keys.cannot_spell(rv, &mut Vec::new()) {
            return Err(refuse_at(KEY_OF_UNKNOWN_TYPE, &walk.path, k));
        }
        match (tv, rv, ScalarSlot::of(entry, src, offsets)) {
            _ if tv == rv => {}
            (Node::Map(tc), Node::Map(rc), _) if !tc.is_empty() && !rc.is_empty() => {
                if is_collection_alias(entry.value) {
                    return Err(refuse_at(
                        "the value is an alias to a mapping, which cannot be edited inside",
                        &walk.path,
                        k,
                    ));
                }
                walk.path.push(Step::Key(k.clone()));
                diff_map(tc, rc, entry.value, src, offsets, walk)?;
                walk.path.pop();
            }
            (_, _, Some(slot)) if is_flow_mapping(node, src, offsets) => {
                let value = FlowStyle::of(&entries, src).value(rv, &keys, &mut Vec::new());
                walk.edits
                    .push(flow_value_slot(entry, slot, src, offsets).holding(&value));
            }
            (_, _, Some(slot))
                if is_flow_collection(entry.value, src, offsets)
                    && !fills_an_empty_collection(tv, rv) =>
            {
                let value = FlowStyle::of_value(entry.value, src, offsets).value(
                    rv,
                    &keys,
                    &mut Vec::new(),
                );
                walk.edits
                    .push(flow_value_slot(entry, slot, src, offsets).holding(&value));
            }
            (Node::Leaf(_), Node::Leaf(_), Some(slot)) => {
                walk.edits
                    .push(slot.holding(YamlCodec::emit(rv).trim_end_matches('\n')));
            }
            _ => {
                // A structural change (to/from a block): re-render the whole entry.
                let ind = line_indent(src, offsets, entry.key_start);
                let frag = emit_entry(k, rv, ind, &keys.under(k));
                let tags = walk.key_tags(src, offsets);
                let frag = with_the_key_as_written(entry, frag, ind, src, tags)
                    .map_err(|why| refuse_at(why, &walk.path, k))?;
                let re_render = Edit {
                    start: offsets.line_start(entry.key_start),
                    end: entry.end,
                    text: format!("{frag}\n"),
                };
                if !push_line_edit(re_render, walk) {
                    return Err(refuse_at(SHARED_LINE, &walk.path, k));
                }
            }
        }
    }

    // Added keys: one combined insertion after the mapping's last entry.
    let added: Vec<&String> = rmap.keys().filter(|k| !tmap.contains_key(*k)).collect();
    if added.is_empty() {
        return Ok(());
    }
    let siblings = KeySpellings::of_entries(&entries, src, walk.key_tags(src, offsets));
    if let Some(flow) = &flow {
        let style = FlowStyle::of(&entries, src);
        let added: Vec<String> = added
            .iter()
            .map(|key| style.entry(key, &rmap[*key], &siblings, &mut Vec::new()))
            .collect();
        let additions = flow.additions(&entries, &flow_removals, &added, rmap, src, offsets);
        walk.edits.extend(additions);
        return Ok(());
    }
    // Need an existing sibling to anchor indentation and insertion point.
    let last = entries.last().ok_or_else(|| Error::UnsafeEdit {
        kind: YamlCodec::KIND,
        refusal: Refusal::because("the mapping has no entry to add new keys after")
            .at(walk.path.clone()),
    })?;
    let at = last.end_with_comments;
    let ind = entry_indent(src, offsets, entries[0].key_start);
    let unterminated_end = at == src.len() && !src.ends_with('\n');
    if unterminated_end && ends_in_a_block_scalar(src) {
        return Err(refuse_at(
            "the file ends in a block scalar with no line break after it, \
             whose value a line added after it would change for other readers",
            &walk.path,
            added[0],
        ));
    }
    let mut text = String::new();
    if unterminated_end && !walk.final_line_break {
        walk.final_line_break = true;
        text.push('\n');
    }
    for k in added {
        text.push_str(&emit_entry(k, &rmap[k], ind, &siblings));
        text.push('\n');
    }
    walk.edits.push(Edit {
        start: at,
        end: at,
        text,
    });
    Ok(())
}

/// Whether `src` ends inside a literal or folded block scalar. One that ends
/// the text with no line break after it has none at the end of its value, but
/// saphyr reads one in regardless, so a line added after it would change the
/// value for every other reader without the round trip seeing it. Only a
/// stripped one (`|-`) would be safe; it is not told apart.
///
/// It is the last block scalar that matters, though a scalar may follow it,
/// as the empty value after a `? |` key does, and only when nothing but
/// whitespace follows its span: a comment indented less than its content
/// ends it, and saphyr's span then stops at the comment.
fn ends_in_a_block_scalar(src: &str) -> bool {
    use saphyr_parser::{Event, Parser, ScalarStyle};
    let mut last_block_end = None;
    for event in Parser::new_from_iter(src.chars()) {
        let Ok((Event::Scalar(_, ScalarStyle::Literal | ScalarStyle::Folded, ..), span)) = event
        else {
            continue;
        };
        last_block_end = Some(span.end.index());
    }
    last_block_end.is_some_and(|end| {
        src.chars()
            .skip(end)
            .all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
    })
}

/// A flow mapping `diff_map` edits: where its brackets are and where each of
/// its entries starts, an explicit `?` and any anchor or tag before the key
/// included.
struct FlowMapping {
    open: usize,
    close: usize,
    starts: Vec<usize>,
}

impl FlowMapping {
    /// The text to remove for the entries the result drops, one range per run
    /// of neighbouring entries, so a run never splits the separators between
    /// them, or the reason it cannot be done and the key it stops at. In order
    /// of preference, a run goes:
    ///
    /// 1. on lines of its own, as whole lines, as in a block mapping, so a
    ///    comment on them goes with it, and when that leaves the comma after
    ///    the kept entry before it trailing where the mapping had none, that
    ///    comma too, so JSON read as YAML stays JSON;
    /// 2. with the separator after it, when the next entry follows on the
    ///    run's last line (`{a: 1, b: 2}` less `a`);
    /// 3. with the separator before it, after a kept entry (`{a: 1, b: 2}` less
    ///    `b`), unless that holds the kept entry's comment;
    /// 4. at the start of the mapping, through the comma after it and the rest
    ///    of its line, a comment there being the run's, but not the line break,
    ///    and then from the spaces and tabs before it on its line;
    /// 5. when it is every entry, through any trailing comma.
    fn removals<'a>(
        &self,
        entries: &'a [MarkedEntry],
        rmap: &IndexMap<String, Node<YamlLeaf>>,
        src: &str,
        offsets: &ByteOffsets,
    ) -> Result<Vec<Range<usize>>, (&'static str, &'a str)> {
        let removed: Vec<bool> = entries
            .iter()
            .map(|entry| !rmap.contains_key(&entry.key))
            .collect();
        let mut removals = Vec::new();
        let mut next = 0;
        while let Some(first) = removed[next..].iter().position(|&r| r).map(|i| next + i) {
            let after = removed[first..]
                .iter()
                .position(|&r| !r)
                .map_or(entries.len(), |i| first + i);
            next = after;
            let key = entries[first].key.as_str();
            let start = self.starts[first];
            let end = entries[after - 1].content_end;
            let separator_after = (after < entries.len()).then(|| &src[end..self.starts[after]]);
            let removal = if starts_its_line(src, offsets, start)
                && ends_its_line(src, offsets, end)
            {
                let last = &entries[entries.len() - 1];
                let takes_the_last_entry = after == entries.len()
                    && comma_between(src, last.content_end, self.close).is_none();
                if takes_the_last_entry && first > 0 {
                    let kept_comma = comma_between(src, entries[first - 1].content_end, start);
                    if let Some(comma) = kept_comma {
                        let (line_start, line_end) =
                            (offsets.line_start(comma), offsets.line_end(comma));
                        let alone = src[line_start..line_end].trim() == ",";
                        removals.push(if alone {
                            line_start..line_end
                        } else {
                            comma..comma + 1
                        });
                    }
                }
                offsets.line_start(start)..offsets.line_end(end)
            } else if separator_after.is_some_and(|separator| !separator.contains('\n')) {
                start..self.starts[after]
            } else if first > 0 && !src[entries[first - 1].content_end..start].contains('#') {
                entries[first - 1].content_end..end
            } else if first == 0 {
                let limit = separator_after.map_or(self.close, |separator| end + separator.len());
                match comma_between(src, end, limit) {
                    Some(comma) => match src[comma + 1..limit].find(['\r', '\n']) {
                        Some(line_break) => {
                            let spaces_before = src[..start].trim_end_matches([' ', '\t']);
                            spaces_before.len()..comma + 1 + line_break
                        }
                        None => start..limit,
                    },
                    None if after == entries.len() => start..end,
                    None => return Err((FLOW_COMMENT, key)),
                }
            } else {
                return Err((FLOW_COMMENT, key));
            };
            removals.push(removal);
        }
        Ok(removals)
    }

    /// The edits that add the `added` entries, written in the mapping's own
    /// style (see [`FlowStyle::of`]), after the last entry `rmap` keeps, once
    /// `removals` are made. Where the closing bracket then follows that entry
    /// on its line, they go there, before any trailing comma (`{a: 1, b: 2}`).
    /// Otherwise each goes on a line of its own after that entry's line,
    /// indented like it, with a comma added after the entry if it has none and
    /// a trailing comma if the mapping's last entry had one. With no entry
    /// kept, they go right after the opening bracket.
    fn additions(
        &self,
        entries: &[MarkedEntry],
        removals: &[Range<usize>],
        added: &[String],
        rmap: &IndexMap<String, Node<YamlLeaf>>,
        src: &str,
        offsets: &ByteOffsets,
    ) -> Vec<Edit> {
        let style = FlowStyle::of(entries, src);
        let insert = |at: usize, text: String| Edit {
            start: at,
            end: at,
            text,
        };
        let Some(kept) = entries
            .iter()
            .rposition(|entry| rmap.contains_key(&entry.key))
        else {
            return vec![insert(self.open + 1, added.join(style.comma))];
        };
        let anchor = entries[kept].content_end;
        let surviving = Surviving { src, removals };
        let Some(line_break) = surviving.find(anchor, self.close, |c| c == '\n') else {
            let text: String = added
                .iter()
                .map(|entry| format!("{}{entry}", style.comma))
                .collect();
            return vec![insert(anchor, text)];
        };
        let mut edits = Vec::new();
        let comma_kept = surviving
            .find(anchor, line_break, |c| c == ',' || c == '#')
            .is_some_and(|at| src[at..].starts_with(','));
        if !comma_kept {
            edits.push(insert(anchor, ",".to_string()));
        }
        let last = &entries[entries.len() - 1];
        let trailing_comma = comma_between(src, last.content_end, self.close).is_some();
        let start = self.starts[kept];
        let line_start = offsets.line_start(start);
        let indent = if starts_its_line(src, offsets, start) {
            src[line_start..start].to_string()
        } else {
            " ".repeat(src[line_start..start].chars().count())
        };
        let count = added.len();
        let text: String = added
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let comma = if i + 1 < count || trailing_comma {
                    ","
                } else {
                    ""
                };
                format!("{indent}{entry}{comma}\n")
            })
            .collect();
        edits.push(insert(line_break + 1, text));
        edits
    }
}

/// Why a flow mapping's entry cannot be removed: every separator next to it
/// holds a comment that is not the entry's.
const FLOW_COMMENT: &str =
    "a comment sits between the entry and the rest of the flow mapping holding it";

/// The text of `src` that `removals`, sorted, leave.
struct Surviving<'a> {
    src: &'a str,
    removals: &'a [Range<usize>],
}

impl Surviving<'_> {
    /// Where the first char in `from..to` that `removals` leave and that
    /// matches `wanted` is.
    fn find(&self, from: usize, to: usize, wanted: impl Fn(char) -> bool) -> Option<usize> {
        let mut removals = self.removals.iter().peekable();
        for (offset, c) in self.src[from..to].char_indices() {
            let at = from + offset;
            while removals.next_if(|removal| removal.end <= at).is_some() {}
            if removals.peek().is_some_and(|removal| removal.start <= at) {
                continue;
            }
            if wanted(c) {
                return Some(at);
            }
        }
        None
    }
}

/// The start of a flow mapping's entry whose key starts at `key_start`: the
/// key's own start, moved back over an explicit `?` and any anchor or tag, but
/// not before `floor`, where the text before the entry ends, and not onto an
/// earlier line holding a comment, whose last word only looks like one.
fn flow_entry_start(src: &str, floor: usize, key_start: usize) -> usize {
    const SEPARATORS: [char; 5] = [' ', '\t', '\r', '\n', ','];
    let mut start = key_start;
    loop {
        let before = src[floor..start].trim_end_matches(SEPARATORS);
        let token_start = before.rfind(SEPARATORS).map_or(0, |i| i + 1);
        let token = &before[token_start..];
        let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
        let comment_on_line = line.starts_with('#') || line.contains(" #") || line.contains("\t#");
        let on_an_earlier_line = src[floor + before.len()..start].contains('\n');
        if !(token == "?" || token.starts_with(['&', '!']))
            || (on_an_earlier_line && comment_on_line)
        {
            return start;
        }
        start = floor + token_start;
    }
}

/// [`flow_entry_start`] for each of a flow mapping's `entries`, the mapping's
/// `{` being at `open`.
fn flow_entry_starts(entries: &[MarkedEntry], open: usize, src: &str) -> Vec<usize> {
    let mut floor = open + 1;
    entries
        .iter()
        .map(|entry| {
            let start = flow_entry_start(src, floor, entry.key_start);
            floor = entry.content_end;
            start
        })
        .collect()
}

/// Whether only spaces and tabs precede `pos` on its line.
fn starts_its_line(src: &str, offsets: &ByteOffsets, pos: usize) -> bool {
    src[offsets.line_start(pos)..pos]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

/// Whether nothing but a comma, a comment, spaces and tabs follow `pos` on its
/// line.
fn ends_its_line(src: &str, offsets: &ByteOffsets, pos: usize) -> bool {
    let rest = src[pos..offsets.line_end(pos)].trim_start_matches([' ', '\t']);
    let rest = rest.strip_prefix(',').unwrap_or(rest);
    let rest = rest.trim_start_matches([' ', '\t']);
    rest.is_empty() || rest.starts_with(['#', '\r', '\n'])
}

/// Where the comma in the separator `src[from..to]` is, if one comes before
/// any comment.
fn comma_between(src: &str, from: usize, to: usize) -> Option<usize> {
    let separator = &src[from..to];
    let at = separator.find([',', '#'])?;
    separator[at..].starts_with(',').then_some(from + at)
}

/// `slot`, the scalar slot of `entry`, widened for a value written in flow form:
/// through the old value's closing bracket when that is a flow collection, and
/// back to a tag before the value, on the key's line or the value's own, which
/// could otherwise be left on a value of another kind (`!!seq` over a mapping).
/// saphyr starts a flow collection's span at its bracket, after any tag.
fn flow_value_slot<'a>(
    entry: &MarkedEntry,
    slot: ScalarSlot<'a>,
    src: &str,
    offsets: &ByteOffsets,
) -> ScalarSlot<'a> {
    let end = closing_bracket(entry.value, src, offsets).map_or(slot.end, |close| close + 1);
    let start = [
        ValueProperties::after(src, entry.key_end).and_then(|properties| properties.retyping_start),
        tag_before(src, offsets, entry.key_end, entry.value_start),
    ]
    .into_iter()
    .flatten()
    .fold(slot.start, usize::min);
    ScalarSlot { start, end, ..slot }
}

/// Where the first tag among the anchors and tags just before `value_start` on
/// its line starts, if there is one. The scan stops at `key_end`, so a word of
/// the key on that line (`x !y: [1]`) is never taken for a tag.
fn tag_before(
    src: &str,
    offsets: &ByteOffsets,
    key_end: usize,
    value_start: usize,
) -> Option<usize> {
    let floor = offsets.line_start(value_start).max(key_end);
    let mut tag = None;
    let mut start = value_start;
    loop {
        let before = src[floor..start].trim_end_matches([' ', '\t']);
        let token_start = before.rfind([' ', '\t']).map_or(0, |i| i + 1);
        let token = &before[token_start..];
        if token.starts_with('!') {
            tag = Some(floor + token_start);
        } else if !token.starts_with('&') {
            return tag;
        }
        start = floor + token_start;
    }
}

/// How the entries of a flow mapping or sequence are written, for adding or
/// replacing entries so they match.
struct FlowStyle<'a> {
    /// What goes between two entries: a comma and the spaces around it.
    comma: &'a str,
    /// What goes between a key and its value: a colon and the spaces around it.
    colon: &'a str,
    /// Whether keys and strings are double-quoted and null is `null`, as in
    /// JSON.
    json: bool,
}

impl<'a> FlowStyle<'a> {
    /// The style of the mapping whose `entries` these are, read off its last
    /// entry and the separator before it. The colon is copied from the last
    /// entry and the comma from the separator, each only when it is the bare
    /// punctuation with spaces or tabs around it; otherwise they are `: ` and
    /// `, `, or `,` beside a colon with nothing after it, as in minified JSON.
    /// A double-quoted last key makes every new key and string double-quoted.
    /// A colon with nothing after it is copied only then: after a plain key it
    /// would join the key and value into one scalar (`b:1`).
    fn of(entries: &[MarkedEntry], src: &'a str) -> Self {
        let bare = |start: usize, end: usize, punctuation: &str| {
            src.get(start..end)
                .filter(|text| text.trim_matches([' ', '\t']) == punctuation)
        };
        let last = &entries[entries.len() - 1];
        let json = src[last.key_start..].starts_with('"');
        let colon = bare(last.key_end, last.value_start, ":")
            .filter(|colon| json || !colon.ends_with(':'))
            .unwrap_or(": ");
        let comma = entries
            .len()
            .checked_sub(2)
            .and_then(|previous| bare(entries[previous].content_end, last.key_start, ","))
            .unwrap_or(if colon.ends_with(':') { "," } else { ", " });
        Self { comma, colon, json }
    }

    /// The style of `node`, a flow mapping or sequence that is the value of a
    /// block mapping's entry, read off its own entries: a mapping's as
    /// [`FlowStyle::of`] reads them, a sequence's comma from the separator
    /// after its first item, and double quotes from a double-quoted first item.
    /// What it does not show is `: ` and `, `, without quotes.
    fn of_value(node: &MarkedYaml, src: &'a str, offsets: &ByteOffsets) -> Self {
        let mut style = Self {
            comma: ", ",
            colon: ": ",
            json: false,
        };
        match &node.data {
            YamlData::Mapping(m) if !m.is_empty() => {
                if let Some(entries) = marked_entries(node, src, offsets) {
                    style = Self::of(&entries, src);
                }
            }
            YamlData::Sequence(items) if !items.is_empty() => {
                let first = &items[0];
                style.json = offsets
                    .of(first.span.start)
                    .is_some_and(|start| src[start..].starts_with('"'));
                let separator = items.get(1).and_then(|second| {
                    let end = content_end(first, src, offsets)?;
                    src.get(end..offsets.of(second.span.start)?)
                });
                if let Some(comma) = separator.filter(|text| text.trim_matches([' ', '\t']) == ",")
                {
                    style.comma = comma;
                }
            }
            _ => {}
        }
        style
    }

    /// `key: value` in this style, or `? key : value` when the key with the
    /// spaces before the colon runs past [`MAX_IMPLICIT_KEY_CHARS`]. YAML 1.2
    /// sets no limit in a flow mapping, but PyYAML and libyaml refuse such a
    /// key there too. That holds in JSON style as well, though JSON has no
    /// other way to write the key: the file is read as YAML.
    ///
    /// The key, in a mapping at `path`, is written as `keys` spells it there,
    /// and as a string otherwise.
    fn entry(
        &self,
        key: &str,
        value: &Node<YamlLeaf>,
        keys: &KeySpellings,
        path: &mut Vec<Option<String>>,
    ) -> String {
        let spelled = keys.spell(path, key);
        path.push(Some(key.to_string()));
        let value = self.value(value, keys, path);
        path.pop();
        if let Some(spelled) = spelled {
            let space = if self.colon.ends_with([' ', '\t']) {
                ""
            } else {
                " "
            };
            return format!("{spelled}{}{space}{value}", self.colon);
        }
        let key = self.string(key);
        let spaces_before_colon = self.colon.len() - self.colon.trim_start().len();
        if key.chars().count() + spaces_before_colon > MAX_IMPLICIT_KEY_CHARS {
            return format!("? {key} : {value}");
        }
        format!("{key}{}{value}", self.colon)
    }

    /// `value`, at `path`, written in flow form, nested collections included,
    /// its keys spelled as `keys` spells them.
    fn value(
        &self,
        value: &Node<YamlLeaf>,
        keys: &KeySpellings,
        path: &mut Vec<Option<String>>,
    ) -> String {
        match value {
            Node::Map(map) => {
                let entries: Vec<String> = map
                    .iter()
                    .map(|(k, v)| self.entry(k, v, keys, path))
                    .collect();
                format!("{{{}}}", entries.join(self.comma))
            }
            Node::Array(items) => {
                path.push(None);
                let items: Vec<String> = items
                    .iter()
                    .map(|item| self.value(item, keys, path))
                    .collect();
                path.pop();
                format!("[{}]", items.join(self.comma))
            }
            Node::Leaf(YamlLeaf::String(s)) => self.string(s),
            Node::Leaf(YamlLeaf::Null) if self.json => "null".to_string(),
            Node::Leaf(leaf) => emit_fragment(&Yaml::from(leaf)),
        }
    }

    /// `s` as a scalar, double-quoted in a JSON-style mapping. saphyr leaves a
    /// string plain only when it holds no `"`, `\` or line break, so quoting
    /// its plain form needs no escapes.
    fn string(&self, s: &str) -> String {
        let emitted = emit_fragment(&yaml_string(s.to_string()));
        if self.json && !emitted.starts_with('"') {
            format!("\"{emitted}\"")
        } else {
            emitted
        }
    }
}

/// `frag`, an entry [`emit_entry`] rendered at `ind` for `entry`, with the
/// key written as the target has it when that key is not a string (`200:`),
/// so a re-render does not turn it into one (`"200":`). A re-render drops a
/// tag before the key, which only `!!str` survives: the key is written as a
/// string anyway. Any other tag is refused, since the key's type may rest on
/// it (`!!int "200"` is an integer to PyYAML, a string to saphyr).
fn with_the_key_as_written(
    entry: &MarkedEntry,
    frag: String,
    ind: usize,
    src: &str,
    tags: &HashMap<usize, bool>,
) -> Result<String, &'static str> {
    match tags.get(&entry.key_start) {
        None => {}
        Some(true) => return Ok(frag),
        Some(false) => return Err("the key has a tag, which re-rendering the entry would drop"),
    }
    let written = &src[entry.key_start..entry.key_end];
    if entry.key_kind == KeyKind::String {
        return Ok(frag);
    }
    if read_key(written) != Some((entry.key.clone(), entry.key_kind)) {
        return Err("the key's text does not read as the key on its own");
    }
    let emitted_key = emit_fragment(&yaml_string(entry.key.clone()));
    let rest = frag
        .get(ind..)
        .and_then(|after_indent| after_indent.strip_prefix(emitted_key.as_str()))
        .ok_or("the re-rendered entry does not open with its key")?;
    Ok(format!("{}{written}{rest}", " ".repeat(ind)))
}

/// Why a value is refused when it is written again from the result and holds a
/// key whose type the target does not settle: one the target writes as two
/// kinds at the same position (`200:` in one record, `"200":` in another),
/// behind a tag other than `!!str`, which writing the key without it may
/// change the type of (`!!int "200"` is a string to saphyr, an integer to
/// PyYAML), or as an alias to a number or bool.
const KEY_OF_UNKNOWN_TYPE: &str =
    "the value holds a key the target writes as two types, behind a tag or as an alias, which \
     rewriting the value cannot keep";

/// How the target writes keys, so a value written again from the result keeps
/// each key's type, and a key new to a mapping takes its siblings' kind.
///
/// Mappings are found by the key path to them from the value written, a
/// sequence's element counting as `None`, so the records of one sequence
/// share an entry: a new record's keys take the kind its fellow records'
/// keys share. There each key the target has is kept as its text and kind;
/// one the target writes as two kinds, or behind a tag other than `!!str`, is
/// [`Spelled::Unknown`].
#[derive(Default)]
struct KeySpellings {
    maps: HashMap<Vec<Option<String>>, HashMap<String, Spelled>>,
}

/// How the target writes one key (see [`KeySpellings`]).
#[derive(Clone, PartialEq)]
enum Spelled {
    As { text: String, kind: KeyKind },
    Unknown,
}

impl Spelled {
    /// The key spanning `start..end` in `src`, of `kind`, whose tag `tags`
    /// gives (see [`scalar_tags`]). A number or bool written as an alias is
    /// [`Spelled::Unknown`]: its text is `*name`, which is not the key's.
    fn of(src: &str, start: usize, end: usize, kind: KeyKind, tags: &HashMap<usize, bool>) -> Self {
        let text = &src[start..end];
        if tags.get(&start) == Some(&false) || (kind != KeyKind::String && text.starts_with('*')) {
            return Spelled::Unknown;
        }
        Spelled::As {
            text: text.to_string(),
            kind,
        }
    }

    fn kind(&self) -> Option<KeyKind> {
        match self {
            Spelled::As { kind, .. } => Some(*kind),
            Spelled::Unknown => None,
        }
    }
}

impl KeySpellings {
    /// The keys of `node`, a value in the target, at and below the empty path.
    fn of(
        node: &MarkedYaml,
        src: &str,
        offsets: &ByteOffsets,
        tags: &HashMap<usize, bool>,
    ) -> Self {
        let mut keys = KeySpellings::default();
        keys.add(node, &mut Vec::new(), src, offsets, tags);
        keys
    }

    /// The keys of the target mapping whose `entries` these are, at the empty
    /// path, for the keys added to it.
    fn of_entries(entries: &[MarkedEntry], src: &str, tags: &HashMap<usize, bool>) -> Self {
        let known = entries
            .iter()
            .map(|entry| {
                let spelled =
                    Spelled::of(src, entry.key_start, entry.key_end, entry.key_kind, tags);
                (entry.key.clone(), spelled)
            })
            .collect();
        KeySpellings {
            maps: HashMap::from([(Vec::new(), known)]),
        }
    }

    /// `self` with every path under a key `key`, for a value written as the
    /// value of an entry with that key.
    fn under(&self, key: &str) -> Self {
        let maps = self
            .maps
            .iter()
            .map(|(path, keys)| {
                let mut under = vec![Some(key.to_string())];
                under.extend(path.iter().cloned());
                (under, keys.clone())
            })
            .collect();
        KeySpellings { maps }
    }

    fn add(
        &mut self,
        node: &MarkedYaml,
        path: &mut Vec<Option<String>>,
        src: &str,
        offsets: &ByteOffsets,
        tags: &HashMap<usize, bool>,
    ) {
        match &node.data {
            YamlData::Mapping(m) => {
                self.maps.entry(path.clone()).or_default();
                for (key, value) in m {
                    let YamlData::Value(scalar) = &key.data else {
                        continue;
                    };
                    let Ok(name) = key_string(scalar) else {
                        continue;
                    };
                    let spelled = match (offsets.of(key.span.start), offsets.of(key.span.end)) {
                        (Some(start), Some(end)) => {
                            Spelled::of(src, start, end, KeyKind::of(scalar), tags)
                        }
                        _ => Spelled::Unknown,
                    };
                    let known = self.maps.entry(path.clone()).or_default();
                    let seen = known.entry(name.clone()).or_insert_with(|| spelled.clone());
                    if seen.kind() != spelled.kind() {
                        *seen = Spelled::Unknown;
                    }
                    path.push(Some(name));
                    self.add(value, path, src, offsets, tags);
                    path.pop();
                }
            }
            YamlData::Sequence(items) => {
                path.push(None);
                for item in items {
                    self.add(item, path, src, offsets, tags);
                }
                path.pop();
            }
            _ => {}
        }
    }

    /// The text to write `key`, in a mapping at `path`, as: the target's own
    /// text when it has the key as a number or bool there; for a key new
    /// there, its own text when it is the canonical spelling of the kind
    /// every key the target has there shares, and that kind is a number or a
    /// bool (`500` among `200` and `404`), and no float key there has its value
    /// (`-0.0` beside `0.0`, which would be one key twice); otherwise `None`,
    /// a string.
    fn spell(&self, path: &[Option<String>], key: &str) -> Option<String> {
        let known = self.maps.get(path)?;
        if let Some(spelled) = known.get(key) {
            return match spelled {
                Spelled::As { text, kind } if *kind != KeyKind::String => Some(text.clone()),
                _ => None,
            };
        }
        let mut kinds = known.values().map(Spelled::kind);
        let kind = kinds.next()??;
        let equals_a_sibling = kind == KeyKind::Float
            && key
                .parse::<f64>()
                .is_ok_and(|value| known.keys().any(|other| other.parse() == Ok(value)));
        (kinds.all(|other| other == Some(kind))
            && !equals_a_sibling
            && reads_as_plain_key(key, kind))
        .then(|| key.to_string())
    }

    /// Whether `node`, at `path`, holds a key that is [`Spelled::Unknown`]
    /// where it stands, which writing it would give a type the target does not.
    fn cannot_spell(&self, node: &Node<YamlLeaf>, path: &mut Vec<Option<String>>) -> bool {
        match node {
            Node::Map(map) => map.iter().any(|(key, value)| {
                let unknown = self
                    .maps
                    .get(path.as_slice())
                    .is_some_and(|known| known.get(key) == Some(&Spelled::Unknown));
                path.push(Some(key.clone()));
                let below = self.cannot_spell(value, path);
                path.pop();
                unknown || below
            }),
            Node::Array(items) => {
                path.push(None);
                let found = items.iter().any(|item| self.cannot_spell(item, path));
                path.pop();
                found
            }
            Node::Leaf(_) => false,
        }
    }
}

/// Where each tagged scalar in `src` starts, as a byte offset, and whether its
/// tag is `!!str`, and likewise each alias to one, which the marked tree
/// spans as the alias itself. The marked tree holds keys already resolved,
/// so only the parser's events still carry their tags, a tag on the `?` line
/// above a key included.
fn scalar_tags(src: &str, offsets: &ByteOffsets) -> HashMap<usize, bool> {
    use saphyr_parser::{Event, Parser};
    let mut anchored_tags = HashMap::new();
    let mut tags = HashMap::new();
    for (event, span) in Parser::new_from_iter(src.chars()).filter_map(Result::ok) {
        let (start, is_str) = match event {
            Event::Scalar(_, _, anchor, Some(tag)) => {
                let is_str = tag.is_yaml_core_schema() && tag.suffix == "str";
                if anchor != 0 {
                    anchored_tags.insert(anchor, is_str);
                }
                (span.start, is_str)
            }
            Event::Alias(anchor) => match anchored_tags.get(&anchor) {
                Some(&is_str) => (span.start, is_str),
                None => continue,
            },
            _ => continue,
        };
        if let Some(start) = offsets.of(start) {
            tags.insert(start, is_str);
        }
    }
    tags
}

/// Render a single `key: value` entry as YAML, indented by `ind` spaces, its
/// keys spelled as `keys` spells them, the entry's own at the empty path.
fn emit_entry(key: &str, value: &Node<YamlLeaf>, ind: usize, keys: &KeySpellings) -> String {
    let entry = Node::Map(IndexMap::from([(key.to_string(), value.clone())]));
    let spell = |path: &[Option<String>], key: &str| keys.spell(path, key);
    indent_lines(
        YamlCodec::emit_spelled(&entry, &spell).trim_end_matches('\n'),
        ind,
    )
}

/// Emit a YAML node as a fragment: no leading `---` marker, no trailing newline.
fn emit_fragment(y: &Yaml) -> String {
    emit_without_marker(y).trim_end_matches('\n').to_string()
}

/// Prefix every non-empty line with `ind` spaces.
fn indent_lines(s: &str, ind: usize) -> String {
    let pad = " ".repeat(ind);
    s.lines()
        .map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("{pad}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Byte column where the entry whose key starts at `key_start` begins: the
/// key's own column, moved left over an explicit `?` and any anchor or tag in
/// front of the key. It stops at any other token, such as the `:` of an
/// explicit key whose value mapping starts on that line (`: x: 1`). Tokens split
/// only on spaces and tabs, YAML's separators: an anchor name may hold other
/// whitespace, such as a no-break space.
fn entry_indent(src: &str, offsets: &ByteOffsets, key_start: usize) -> usize {
    let prefix = &src[offsets.line_start(key_start)..key_start];
    let mut column = prefix.len();
    loop {
        let before = prefix[..column].trim_end_matches([' ', '\t']);
        let token_start = before.rfind([' ', '\t']).map_or(0, |i| i + 1);
        let token = &before[token_start..];
        if !(token == "?" || token.starts_with(['&', '!'])) {
            return column;
        }
        column = token_start;
    }
}

/// Leading-space width of the line containing `idx`: an entry's block indent,
/// which differs from its key's column for an explicit `? key` and for a tagged
/// or anchored key. Tabs are not YAML indentation, so only spaces count.
fn line_indent(src: &str, offsets: &ByteOffsets, idx: usize) -> usize {
    let line = &src[offsets.line_start(idx)..];
    line.len() - line.trim_start_matches(' ').len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{EditsInPlace, FormatKind, Written};
    use crate::test_support::within_a_minute;

    /// Parse YAML text into a `Node` by the same rules as reading a file.
    fn parse_node(text: &str) -> Option<Node<YamlLeaf>> {
        YamlCodec::parse(text.as_bytes()).ok()
    }

    /// The reconciled result expressed directly as a YAML document.
    fn result(yaml: &str) -> Node<YamlLeaf> {
        parse_node(yaml).unwrap()
    }

    /// `text` edited to read as `result`, as a run's write would edit it: the
    /// editor, then the read-back check every edit must pass.
    fn apply(text: &str, result: &Node<YamlLeaf>) -> Result<String, Error> {
        let target = parse_node(text).ok_or_else(|| refuse("the target no longer parses"))?;
        let out = edit(text, &target, result)?;
        YamlCodec::reads_back(&out, result, Written::InPlace).map_err(|refusal| {
            Error::UnsafeEdit {
                kind: YamlCodec::KIND,
                refusal,
            }
        })?;
        Ok(out)
    }

    #[test]
    fn changes_scalar_preserving_inline_comment() {
        let out = apply("a: 1  # keep\nb: 2\n", &result("a: 9\nb: 2\n")).unwrap();
        assert_eq!(out, "a: 9  # keep\nb: 2\n");
    }

    #[test]
    fn changes_nested_scalar() {
        let out = apply(
            "c:\n  d: 3  # x\n  e: 4\n",
            &result("c:\n  d: 30\n  e: 4\n"),
        )
        .unwrap();
        assert_eq!(out, "c:\n  d: 30  # x\n  e: 4\n");
    }

    #[test]
    fn replaces_a_block_scalar_from_its_header_to_its_last_line() {
        let cases = [
            ("k: |\n  a\n  b\nz: 1\n", "k: x\nz: 1\n", "k: x\nz: 1\n"),
            (
                "k: >-  # c\n  a\n  b\n\n\nz: 1\n",
                "k: x\nz: 1\n",
                "k: x  # c\n\n\nz: 1\n",
            ),
            ("a: 1\ns: |\n  old\n", "a: 1\ns: new\n", "a: 1\ns: new\n"),
            ("a: 1\ns: |\n  old", "a: 1\ns: new\n", "a: 1\ns: new"),
            (
                "? k\n: &a |2-\n   x\nz: 1\n",
                "k: 5\nz: 1\n",
                "? k\n: &a 5\nz: 1\n",
            ),
            (
                "m:\n  k: |+\n    a\n\nz: 1\n",
                "m:\n  k: b\nz: 1\n",
                "m:\n  k: b\n\nz: 1\n",
            ),
            (
                "k: |\r\n  a\r\nz: 1\r\n",
                "k: x\nz: 1\n",
                "k: x\r\nz: 1\r\n",
            ),
            (
                "k: |\n  a\nz: 1\n",
                "k: \"x\\ny\"\nz: 1\n",
                "k: \"x\\ny\"\nz: 1\n",
            ),
            ("k: !!str |\n  x\nz: 1\n", "k: 7\nz: 1\n", "k: 7\nz: 1\n"),
            (
                "k: &a !!str | # c\n  x\nz: 1\n",
                "k: 7\nz: 1\n",
                "k: &a 7 # c\nz: 1\n",
            ),
            (
                "s: |\n  old\u{a0}\nz: 1\n",
                "s: new\nz: 1\n",
                "s: new\nz: 1\n",
            ),
        ];
        for (text, desired, expected) in cases {
            let out = apply(text, &result(desired));
            assert_eq!(out.ok().as_deref(), Some(expected), "{text:?}");
        }
    }

    #[test]
    fn a_tag_is_dropped_when_its_scalar_is_replaced() {
        let out = apply("k: !!str 5  # c\nz: 1\n", &result("k: 7\nz: 1\n")).unwrap();
        assert_eq!(out, "k: 7  # c\nz: 1\n");
        let out = apply("k: &a !!str 5\nz: 1\n", &result("k: 7\nz: 1\n")).unwrap();
        assert_eq!(out, "k: &a 7\nz: 1\n");
    }

    #[test]
    fn a_tag_on_an_earlier_line_than_its_value_keeps_its_comment() {
        let text = "k: !!str # c\n  \"quoted\"\nz: 1\n";
        let out = apply(text, &result("k: other\nz: 1\n")).unwrap();
        assert_eq!(out, "k: !!str # c\n  other\nz: 1\n");
        for text in [
            "k: !!str # c\n  text\nz: 1\n",
            "k: !!str\n  # c\n  text\nz: 1\n",
        ] {
            let out = apply(text, &result("k: 7\nz: 1\n"));
            assert!(
                matches!(
                    out,
                    Err(Error::UnsafeEdit {
                        kind: FormatKind::Yaml,
                        ..
                    })
                ),
                "{text:?}: {out:?}"
            );
        }
    }

    #[test]
    fn sets_a_scalar_on_an_empty_value() {
        let cases = [
            ("k:\nz: 1\n", "k: 5\nz: 1\n"),
            ("k:  # c\nz: 1\n", "k: 5  # c\nz: 1\n"),
            ("m:\n  k:\nz: 1\n", "m:\n  k: 5\nz: 1\n"),
            ("z: 1\nk:", "z: 1\nk: 5"),
            ("k: &a\nz: 1\n", "k: 5\nz: 1\n"),
            ("k: &a # c\nz: 1\n", "k: 5 # c\nz: 1\n"),
            ("k: !!str\nz: 1\n", "k: 5\nz: 1\n"),
            ("k: !!str  # c\nz: 1\n", "k: 5  # c\nz: 1\n"),
            ("k: |\nz: 1\n", "k: 5\nz: 1\n"),
            ("k: |- # c\nz: 1\n", "k: 5 # c\nz: 1\n"),
            ("? k\nz: 1\n", "? k\n: 5\nz: 1\n"),
            ("? k # c\nz: 1\n", "? k # c\n: 5\nz: 1\n"),
            ("m:\n  ? k\n", "m:\n  ? k\n  : 5\n"),
            ("z: 1\n? k", "z: 1\n? k\n: 5"),
            ("? k\n: &a # c\nz: 1\n", "? k\n: 5 # c\nz: 1\n"),
            ("k: !!str\r\nz: 1\r\n", "k: 5\r\nz: 1\r\n"),
            ("? k\r\nz: 1\r\n", "? k\r\n: 5\r\nz: 1\r\n"),
            ("? k # c\n:\nz: 1\n", "? k # c\n: 5\nz: 1\n"),
            (
                "? k\n# between\n: &a\nz: 1\n",
                "? k\n# between\n: 5\nz: 1\n",
            ),
            ("k: >2 # c\n    \nz: 1\n", "k: 5 # c\n    \nz: 1\n"),
            ("{k: } # c\n", "{k: 5 } # c\n"),
            ("{a: 1, k: }\n", "{a: 1, k: 5 }\n"),
            ("{z: 1, k:}\n", "{z: 1, k: 5}\n"),
            ("{k: &a , z: 1}\n", "{k: 5 , z: 1}\n"),
            ("{z: 1, k: &a}\n", "{z: 1, k: 5}\n"),
            ("{k: !!str , z: 1}\n", "{k: 5 , z: 1}\n"),
            ("{z: 1, k: !!str}\n", "{z: 1, k: 5}\n"),
            ("{k, z: 1}\n", "{k: 5, z: 1}\n"),
            ("{z: 1, k}\n", "{z: 1, k: 5}\n"),
            ("{\"k\", \"z\": 1}\n", "{\"k\": 5, \"z\": 1}\n"),
            ("{? k, z: 1}\n", "{? k: 5, z: 1}\n"),
        ];
        for (text, expected) in cases {
            let out = apply(text, &result(expected));
            assert_eq!(out.ok().as_deref(), Some(expected), "{text:?}");
        }
    }

    #[test]
    fn a_scalar_replaced_in_a_json_style_flow_mapping_stays_json() {
        let text = "{\"a\": 1, \"b\": \"s\"}\n";
        let out = apply(text, &result("a: 1\nb: t\n")).unwrap();
        assert_eq!(out, "{\"a\": 1, \"b\": \"t\"}\n");
        let out = apply(text, &result("a: 1\nb: null\n")).unwrap();
        assert_eq!(out, "{\"a\": 1, \"b\": null}\n");
        let out = apply("x: {\"a\":\"s\"}\n", &result("x:\n  a: two words\n")).unwrap();
        assert_eq!(out, "x: {\"a\":\"two words\"}\n");
        let out = apply("{a: 1, b: s}\n", &result("a: 1\nb: null\n")).unwrap();
        assert_eq!(out, "{a: 1, b: ~}\n");
        let out = apply("a: s\n\"b\": 1\n", &result("a: t\nb: 1\n")).unwrap();
        assert_eq!(out, "a: t\n\"b\": 1\n");
    }

    #[test]
    fn no_change_is_byte_identical() {
        let text = "# c\na: 1 # inline\nb:\n  c: 2\n";
        assert_eq!(apply(text, &result(text)).unwrap(), text);
    }

    #[test]
    fn removes_key_with_its_inline_comment() {
        let out = apply("a: 1\nb: 2  # bye\nc: 3\n", &result("a: 1\nc: 3\n")).unwrap();
        assert_eq!(out, "a: 1\nc: 3\n");
    }

    #[test]
    fn empties_a_nested_mapping_to_an_empty_flow_mapping() {
        let out = apply("a: 1\nb:\n  c: 2\n", &result("a: 1\nb: {}\n")).unwrap();
        assert_eq!(out, "a: 1\nb: {}\n");
    }

    #[test]
    fn fills_an_empty_flow_mapping() {
        let out = apply("a: {}\nz: 1\n", &result("a:\n  x: 1\nz: 1\n")).unwrap();
        assert_eq!(out, "a:\n  x: 1\nz: 1\n");
    }

    #[test]
    fn adds_key_at_end_of_mapping() {
        let out = apply("a: 1  # c\n", &result("a: 1\nb: 2\n")).unwrap();
        assert_eq!(out, "a: 1  # c\nb: 2\n");
    }

    #[test]
    fn adds_key_to_a_file_with_no_final_line_break() {
        let out = apply("a: 1  # c", &result("a: 1\nb: 2\n")).unwrap();
        assert_eq!(out, "a: 1  # c\nb: 2\n");
        let out = apply("a: [1, 2]", &result("a: [3]\nb: 2\n")).unwrap();
        assert_eq!(out, "a: [3]\nb: 2\n");
        let out = apply("a: 1\r\nb:\r\n  x: 1", &result("a: 1\nb:\n  x: 1\nc: 3\n")).unwrap();
        assert_eq!(out, "a: 1\r\nb:\r\n  x: 1\r\nc: 3\r\n");
        let out = apply("m:\n  a: 1", &result("m:\n  a: 1\n  b: 2\nc: 3\n")).unwrap();
        assert_eq!(out, "m:\n  a: 1\n  b: 2\nc: 3\n");
        let out = apply("a: 1\n# tail", &result("a: 1\nb: 2\n")).unwrap();
        assert_eq!(out, "a: 1\nb: 2\n# tail");
    }

    #[test]
    fn refuses_to_add_after_a_block_scalar_that_ends_the_file() {
        for text in [
            "s: |\n  text",
            "m:\n  s: >\n    folded\n    text",
            "s: |+\n  text",
            "m:\n  s: |\n    text\n    # c",
            "m:\n  s: |\n    # c\r    more",
            "a: 1\n? |\n  key",
            "a: 1\n? >\n  # c",
        ] {
            let refusal = apply(text, &result(&format!("{text}\nb: 2\n")))
                .unwrap_err()
                .to_string();
            assert!(
                refusal.contains(" at `b`: the file ends in a block scalar with no line break"),
                "{text:?}: {refusal}"
            );
        }
        let out = apply("s: |\n  text\n", &result("s: |\n  text\nb: 2\n")).unwrap();
        assert_eq!(out, "s: |\n  text\nb: 2\n");
    }

    #[test]
    fn adds_after_a_comment_that_ends_the_file_below_a_block_scalar() {
        for text in [
            "m:\n  s: |\n    text\n  # c",
            "m:\n  s: >-\n    a\n    b\n # c",
            "m:\n  s: |\n    # c\n  # c",
            "l:\n  - |\n    text\n  # c",
        ] {
            let out = apply(text, &result(&format!("{text}\nb: 2\n")));
            assert_eq!(out.ok(), Some(format!("{text}\nb: 2\n")), "{text:?}");
        }
    }

    #[test]
    fn adds_a_key_past_1024_characters_explicitly() {
        let long = "k".repeat(1025);
        let out = apply("a: 1\n", &result(&format!("a: 1\n? {long}\n: 1\n"))).unwrap();
        assert_eq!(out, format!("a: 1\n? {long}\n: 1\n"));
        let out = apply(
            "x:\n  a: 1\n",
            &result(&format!("x:\n  a: 1\n  ? {long}\n  : {{p: 1}}\n")),
        )
        .unwrap();
        assert_eq!(out, format!("x:\n  a: 1\n  ? {long}\n  :\n    p: 1\n"));
        let out = apply("{a: 1}\n", &result(&format!("a: 1\n? {long}\n: 1\n"))).unwrap();
        assert_eq!(out, format!("{{a: 1, ? {long} : 1}}\n"));
        let short = "k".repeat(1024);
        let out = apply("{a : 1}\n", &result(&format!("a: 1\n{short}: 1\n"))).unwrap();
        assert_eq!(out, format!("{{a : 1, ? {short} : 1}}\n"));
        let out = apply("{a: 1}\n", &result(&format!("a: 1\n{short}: 1\n"))).unwrap();
        assert_eq!(out, format!("{{a: 1, {short}: 1}}\n"));
        let wide = "\u{e9}".repeat(1025);
        let out = apply("{a: 1}\n", &result(&format!("a: 1\n? {wide}\n: 1\n"))).unwrap();
        assert_eq!(out, format!("{{a: 1, ? {wide} : 1}}\n"));
        let wide = "\u{e9}".repeat(1024);
        let out = apply("{a: 1}\n", &result(&format!("a: 1\n{wide}: 1\n"))).unwrap();
        assert_eq!(out, format!("{{a: 1, {wide}: 1}}\n"));
        let out = apply("{\"a\": 1}\n", &result(&format!("a: 1\n? {long}\n: 1\n"))).unwrap();
        assert_eq!(out, format!("{{\"a\": 1, ? \"{long}\" : 1}}\n"));
    }

    #[test]
    fn adds_key_after_an_explicit_first_key_at_the_block_indent() {
        let out = apply("m:\n  ? a\n  : 1\n", &result("m:\n  a: 1\n  b: 2\n")).unwrap();
        assert_eq!(out, "m:\n  ? a\n  : 1\n  b: 2\n");
    }

    #[test]
    fn adds_key_after_an_anchored_or_tagged_first_key_at_the_block_indent() {
        let out = apply("&k a: 1\nc: 3\n", &result("a: 1\nc: 3\nb: 2\n")).unwrap();
        assert_eq!(out, "&k a: 1\nc: 3\nb: 2\n");
        let out = apply("m:\n  !!str a: 1\n", &result("m:\n  a: 1\n  b: 2\n")).unwrap();
        assert_eq!(out, "m:\n  !!str a: 1\n  b: 2\n");
    }

    #[test]
    fn adds_key_to_a_mapping_on_an_explicit_keys_value_line() {
        let out = apply(
            "? a\n: x: 1\n  y: 2\n",
            &result("a:\n  x: 1\n  y: 2\n  z: 3\n"),
        )
        .unwrap();
        assert_eq!(out, "? a\n: x: 1\n  y: 2\n  z: 3\n");
        let out = apply("? a\n: &k x: 1\n", &result("a:\n  x: 1\n  w: 2\n")).unwrap();
        assert_eq!(out, "? a\n: &k x: 1\n  w: 2\n");
    }

    #[test]
    fn adds_key_below_a_comment_indented_under_an_anchored_or_explicit_key() {
        let out = apply(
            "&k a:\n  b: 1\n  # under a\n",
            &result("a:\n  b: 1\nz: 9\n"),
        )
        .unwrap();
        assert_eq!(out, "&k a:\n  b: 1\n  # under a\nz: 9\n");
        let out = apply(
            "? a\n:\n  b: 1\n  # under a\n",
            &result("a:\n  b: 1\nz: 9\n"),
        )
        .unwrap();
        assert_eq!(out, "? a\n:\n  b: 1\n  # under a\nz: 9\n");
    }

    #[test]
    fn removes_a_comment_indented_under_a_removed_anchored_or_explicit_key() {
        let out = apply("&k a:\n  b: 1\n  # under a\nc: 2\n", &result("c: 2\n")).unwrap();
        assert_eq!(out, "c: 2\n");
        let out = apply("? a\n:\n  b: 1\n  # under a\nc: 2\n", &result("c: 2\n")).unwrap();
        assert_eq!(out, "c: 2\n");
    }

    #[test]
    fn an_anchor_holding_non_ascii_whitespace_is_one_token() {
        let text = "&a\u{a0}b a:\n  x: 1\nc: 1\n";
        assert_eq!(
            apply(text, &result("a:\n  x: 1\nc: 2\n")).unwrap(),
            text.replace("c: 1", "c: 2")
        );
        let out = apply("m:\n  &a\u{3000}b k: 1\n", &result("m:\n  k: 1\n  w: 2\n")).unwrap();
        assert_eq!(out, "m:\n  &a\u{3000}b k: 1\n  w: 2\n");
    }

    #[test]
    fn adds_a_nested_key_before_a_key_added_after_its_mapping() {
        let out = apply("a:\n  x: 1\n", &result("a:\n  x: 1\n  w: 2\nb: 3\n")).unwrap();
        assert_eq!(out, "a:\n  x: 1\n  w: 2\nb: 3\n");
        let out = apply(
            "a:\n  b:\n    x: 1\n",
            &result("a:\n  b:\n    x: 1\n    w: 2\n  c: 4\nd: 5\n"),
        )
        .unwrap();
        assert_eq!(out, "a:\n  b:\n    x: 1\n    w: 2\n  c: 4\nd: 5\n");
        let out = apply(
            "a:\n  b:\n    x: 1\n  # under a\n",
            &result("a:\n  b:\n    x: 1\n    w: 2\n  c: 4\nd: 5\n"),
        )
        .unwrap();
        assert_eq!(
            out,
            "a:\n  b:\n    x: 1\n    w: 2\n  c: 4\n  # under a\nd: 5\n"
        );
    }

    #[test]
    fn writes_new_lines_with_a_crlf_files_line_ending() {
        let out = apply("a: 1\r\nb: 2\r\n", &result("a:\n  x: 1\nb: 2\n")).unwrap();
        assert_eq!(out, "a:\r\n  x: 1\r\nb: 2\r\n");
        let out = apply("a:\r\n  x: 1\r\nb: 2\r\n", &result("a: 5\nb: 2\n")).unwrap();
        assert_eq!(out, "a: 5\r\nb: 2\r\n");
        let out = apply("a: 1\r\n", &result("a: 1\nb:\n  c: 2\n")).unwrap();
        assert_eq!(out, "a: 1\r\nb:\r\n  c: 2\r\n");
        let out = apply("# only\r\n", &result("a:\n  b: 1\n")).unwrap();
        assert_eq!(out, "# only\r\na:\r\n  b: 1\r\n");
        let out = apply("---\r\n# c", &result("a: 1\n")).unwrap();
        assert_eq!(out, "---\r\n# c\r\na: 1\r\n");
        let out = apply("a: 1\r\n", &result("a: \"x\\ny\"\n")).unwrap();
        assert_eq!(out, "a: \"x\\ny\"\r\n");
    }

    #[test]
    fn new_lines_take_the_line_ending_most_lines_have() {
        let out = apply("# hdr\r\na: 1\nb: 2\n", &result("a: 1\nb: 2\nc: 3\n")).unwrap();
        assert_eq!(out, "# hdr\r\na: 1\nb: 2\nc: 3\n");
        let out = apply("# hdr\na: 1\r\nb: 2\r\n", &result("a: 1\nb: 2\nc: 3\n")).unwrap();
        assert_eq!(out, "# hdr\na: 1\r\nb: 2\r\nc: 3\r\n");
        let out = apply("a: 1\r\nb: 2\n", &result("a: 1\nb: 2\nc: 3\n")).unwrap();
        assert_eq!(out, "a: 1\r\nb: 2\nc: 3\n");
    }

    #[test]
    fn adds_key_after_an_alias_to_a_collection() {
        let out = apply(
            "a: &x\n  p: 1\nz: 2\nb: *x\n",
            &result("a:\n  p: 1\nz: 2\nb:\n  p: 1\nc: 3\n"),
        )
        .unwrap();
        assert_eq!(out, "a: &x\n  p: 1\nz: 2\nb: *x\nc: 3\n");
        let out = apply(
            "s: &a\n  x: 1\nu: *a\n",
            &result("s:\n  x: 1\nu:\n  x: 1\no: 1\n"),
        )
        .unwrap();
        assert_eq!(out, "s: &a\n  x: 1\nu: *a\no: 1\n");
        let out = apply(
            "a: &x\n  - 1\nm:\n  k: *x\nz: 1\n",
            &result("a: [1]\nm:\n  k: [1]\n  o: 2\nz: 1\n"),
        )
        .unwrap();
        assert_eq!(out, "a: &x\n  - 1\nm:\n  k: *x\n  o: 2\nz: 1\n");
    }

    #[test]
    fn prunes_or_replaces_an_alias_to_a_collection() {
        let text = "a: &x\n  p: 1\nb: *x\nc: 1\n";
        let out = apply(text, &result("a:\n  p: 1\nc: 1\n")).unwrap();
        assert_eq!(out, "a: &x\n  p: 1\nc: 1\n");
        let out = apply(text, &result("a:\n  p: 1\nb: 3\nc: 1\n")).unwrap();
        assert_eq!(out, "a: &x\n  p: 1\nb: 3\nc: 1\n");
    }

    #[test]
    fn refuses_an_edit_inside_an_alias_to_a_collection() {
        let text = "a: &x\n  p: 1\nb: *x\n";
        for edited in [
            "a:\n  p: 1\nb:\n  p: 2\n",
            "a:\n  p: 1\nb:\n  p: 1\n  q: 2\n",
            "a:\n  p: 1\n  q: 2\nb:\n  p: 1\n  q: 2\n",
        ] {
            let refusal = apply(text, &result(edited)).unwrap_err().to_string();
            assert_eq!(
                refusal,
                "cannot safely edit this YAML at `b`: the value is an alias to a mapping, \
                 which cannot be edited inside; aborting rather than risk corrupting the file",
                "{edited:?}"
            );
        }
    }

    #[test]
    fn a_key_added_after_an_alias_lands_above_a_comment_indented_under_it() {
        let out = apply(
            "a: &x\n  p: 1\nb: *x\n  # c\n",
            &result("a:\n  p: 1\nb:\n  p: 1\no: 1\n"),
        )
        .unwrap();
        assert_eq!(out, "a: &x\n  p: 1\nb: *x\no: 1\n  # c\n");
        let out = apply(
            "base: &b\n  p: 1\nsvc:\n  <<: *b\n  # trailing\nother: 1\n",
            &result("base:\n  p: 1\nsvc:\n  \"<<\":\n    p: 1\n  q: 2\nother: 1\n"),
        )
        .unwrap();
        assert_eq!(
            out,
            "base: &b\n  p: 1\nsvc:\n  <<: *b\n  q: 2\n  # trailing\nother: 1\n"
        );
    }

    #[test]
    fn a_mapping_whose_first_key_is_an_alias_is_not_an_alias() {
        let out = apply(
            "k: &k foo\nm:\n  *k : 1\n# about z\nz: 1\n",
            &result("k: foo\nz: 1\n"),
        )
        .unwrap();
        assert_eq!(out, "k: &k foo\n# about z\nz: 1\n");
        let out = apply(
            "k: &k foo\na:\n  m:\n    *k : 1\n# about z\nz: 1\n",
            &result("k: foo\na:\n  m:\n    foo: 1\n  o: 2\nz: 1\n"),
        )
        .unwrap();
        assert_eq!(
            out,
            "k: &k foo\na:\n  m:\n    *k : 1\n  o: 2\n# about z\nz: 1\n"
        );
    }

    #[test]
    fn adds_nested_subtree() {
        let out = apply("a: 1\n", &result("a: 1\nnew:\n  deep: 2\n")).unwrap();
        assert_eq!(out, "a: 1\nnew:\n  deep: 2\n");
    }

    #[test]
    fn adds_keys_inside_a_flow_mapping_closed_on_its_last_entrys_line() {
        let out = apply("{a: 1}\n", &result("a: 1\nb: 2\nc: 3\n")).unwrap();
        assert_eq!(out, "{a: 1, b: 2, c: 3}\n");
        let out = apply(
            "x: {a: 1}  # c\ny: 2\n",
            &result("x:\n  a: 1\n  b: 2\ny: 2\nz: 3\n"),
        )
        .unwrap();
        assert_eq!(out, "x: {a: 1, b: 2}  # c\ny: 2\nz: 3\n");
        let out = apply(
            "{\"m0\":{\"a\":1},\"m1\":{\"a\":1}}\n",
            &result("m0: {a: 1, b: 2}\nm1: {a: 1, b: 2}\nm2: {a: 1}\n"),
        )
        .unwrap();
        assert_eq!(
            out,
            "{\"m0\":{\"a\":1,\"b\":2},\"m1\":{\"a\":1,\"b\":2},\"m2\":{\"a\":1}}\n"
        );
        let out = apply("{a: 1}\r\n", &result("a: 1\nb: \"x\\ny\"\n")).unwrap();
        assert_eq!(out, "{a: 1, b: \"x\\ny\"}\r\n");
    }

    #[test]
    fn a_key_added_to_a_flow_mapping_goes_before_its_trailing_comma() {
        let out = apply("{a: 1, }\n", &result("a: 1\nb: 2\n")).unwrap();
        assert_eq!(out, "{a: 1, b: 2, }\n");
        let out = apply("x: {a: 1 ,\t}\n", &result("x:\n  a: 1\n  b: 2\n")).unwrap();
        assert_eq!(out, "x: {a: 1, b: 2 ,\t}\n");
    }

    #[test]
    fn a_value_added_to_a_flow_mapping_is_written_in_flow_form() {
        let added = "b:\n  c: [1, {d: ~}]\n  e: {}\n  f: []\n  g: two words\n  h: 'yes'\n";
        let out = apply("{a: 1}\n", &result(&format!("a: 1\n{added}"))).unwrap();
        assert_eq!(
            out,
            "{a: 1, b: {c: [1, {d: ~}], e: {}, f: [], g: two words, h: \"yes\"}}\n"
        );
        let out = apply("{\"a\":1}\n", &result(&format!("a: 1\n{added}"))).unwrap();
        assert_eq!(
            out,
            "{\"a\":1,\"b\":{\"c\":[1,{\"d\":null}],\"e\":{},\"f\":[],\"g\":\"two words\",\"h\":\"yes\"}}\n"
        );
    }

    #[test]
    fn a_key_added_to_a_flow_mapping_copies_its_separators() {
        let out = apply("{a: 1,b: 2}\n", &result("a: 1\nb: 2\nc: 3\n")).unwrap();
        assert_eq!(out, "{a: 1,b: 2,c: 3}\n");
        let out = apply("{a : 1}\n", &result("a: 1\nb: 2\n")).unwrap();
        assert_eq!(out, "{a : 1, b : 2}\n");
        let out = apply("{\"a\": 1}\n", &result("a: 1\nb: 2\n")).unwrap();
        assert_eq!(out, "{\"a\": 1, \"b\": 2}\n");
        let out = apply("{'a':1}\n", &result("a: 1\nb: 2\n")).unwrap();
        assert_eq!(out, "{'a':1, b: 2}\n");
        let out = apply("{a: 1,\n b: 2}\n", &result("a: 1\nb: 2\nc: 3\n")).unwrap();
        assert_eq!(out, "{a: 1,\n b: 2, c: 3}\n");
    }

    #[test]
    fn a_key_added_to_a_flow_mapping_closed_on_a_later_line_goes_on_its_own_line() {
        let out = apply("x: {\n  a: 1,\n}\n", &result("x:\n  a: 1\n  b: 2\n")).unwrap();
        assert_eq!(out, "x: {\n  a: 1,\n  b: 2,\n}\n");
        let out = apply("{\n  a: 1  # c\n}\n", &result("a: 1\nb: 2\nc: 3\n")).unwrap();
        assert_eq!(out, "{\n  a: 1,  # c\n  b: 2,\n  c: 3\n}\n");
        let out = apply("x: {a: 1\n}\n", &result("x:\n  a: 1\n  b: 2\n")).unwrap();
        assert_eq!(out, "x: {a: 1,\n    b: 2\n}\n");
    }

    #[test]
    fn replacing_every_key_of_a_flow_mapping_keeps_its_brackets() {
        let out = apply("{a: 1}\n", &result("b: 2\n")).unwrap();
        assert_eq!(out, "{b: 2}\n");
        let out = apply("x:\n  {a: 1, c: 3, }\n", &result("x:\n  b: 2\n")).unwrap();
        assert_eq!(out, "x:\n  {b: 2}\n");
        let out = apply("{\n  a: 1\n}\n", &result("b: 2\n")).unwrap();
        assert_eq!(out, "{b: 2\n}\n");
    }

    #[test]
    fn an_edit_that_grows_an_aliased_node_past_the_budget_says_so() {
        let aliases = vec!["*a"; 100_000].join(", ");
        let text = format!("a: &a {{k: v}}\nb: [{aliases}]\n");
        let grown = result(&format!("k: v\nk2: {}\n", "x".repeat(3000)));
        let kept = Node::Array(vec![result("k: v\n"); 100_000]);
        let wanted = Node::Map(IndexMap::from([
            ("a".to_string(), grown),
            ("b".to_string(), kept),
        ]));
        let out = apply(&text, &wanted);
        let refusal = out
            .err()
            .map(|refusal| refusal.to_string())
            .unwrap_or_default();
        assert!(
            refusal.contains(": the edited text would expand past the alias budget,"),
            "{refusal}"
        );
    }

    #[test]
    fn a_refusal_names_the_key_it_stops_at() {
        let refusal = apply(
            "m:\n  {a: 1,  # one\n   b: 2}\nz: 1\n",
            &result("m: {a: 1}\nz: 1\n"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains(&format!(" at `m.b`: {FLOW_COMMENT};")),
            "{refusal}"
        );
    }

    #[test]
    fn splice_orders_edits_at_one_offset_and_refuses_overlaps() {
        let edit = |start, end, text: &str| Edit {
            start,
            end,
            text: text.to_string(),
        };
        let spliced = splice(
            "abcdef",
            vec![
                edit(4, 6, "Z"),
                edit(2, 4, "Y"),
                edit(2, 2, "1"),
                edit(2, 2, "2"),
            ],
        );
        assert_eq!(spliced.as_deref(), Some("ab12YZ"));
        assert_eq!(splice("abc", vec![edit(1, 3, "x"), edit(2, 2, "y")]), None);
        assert_eq!(splice("abc", vec![edit(2, 1, "x")]), None);
    }

    #[test]
    fn refuses_non_mapping_root() {
        assert!(apply("- 1\n- 2\n", &result("a: 1\n")).is_err());
    }

    #[test]
    fn line_bounds_match_a_scan_of_the_text_at_every_offset() {
        for text in ["", "\n", "a", "a\n", "ab\n\ncd", "\nx\r\ny\n\n"] {
            let offsets = ByteOffsets::new(text);
            for idx in 0..=text.len() {
                let start = text[..idx].rfind('\n').map_or(0, |p| p + 1);
                let end = text[idx..].find('\n').map_or(text.len(), |p| idx + p + 1);
                assert_eq!(
                    (offsets.line_start(idx), offsets.line_end(idx)),
                    (start, end),
                    "{text:?} at {idx}"
                );
            }
        }
    }

    // ----- scaling -----

    /// Keys in the scaling tests' mapping, or edits spliced into one text:
    /// large enough that a step quadratic in it outlasts [`within_a_minute`] in
    /// a debug build, small enough that the work finishes there in seconds.
    const SCALE: usize = 200_000;

    #[test]
    fn applying_an_unchanged_long_mapping_scales() {
        let text: String = (0..SCALE).map(|i| format!("k{i}: v{i}\n")).collect();
        let unchanged = result(&text);
        let expected = text.clone();
        let out = within_a_minute(move || apply(&text, &unchanged));
        assert_eq!(out.unwrap(), expected);
    }

    // Every edit grows the text, so making each one in place would move all the
    // text after it: tens of megabytes, once per edit.
    #[test]
    fn splicing_many_growing_edits_scales() {
        let line = format!("k: v  # {}\n", "x".repeat(200));
        let text = line.repeat(SCALE);
        let edits = (0..SCALE)
            .map(|i| Edit {
                start: i * line.len() + 3,
                end: i * line.len() + 4,
                text: "longer".to_string(),
            })
            .collect();
        let out = within_a_minute(move || splice(&text, edits));
        assert_eq!(out.unwrap(), line.replace(": v", ": longer").repeat(SCALE));
    }

    // Every entry shares one line, so scanning for its bounds per entry would
    // read the whole line once per entry.
    #[test]
    fn finding_the_entries_of_a_long_flow_mapping_on_one_line_scales() {
        let body: String = (0..SCALE)
            .map(|i| format!("k{i}: v{i},{}", " ".repeat(100)))
            .collect();
        let text = format!("{{{body}}}\n");
        let line_end = text.len();
        let entry_ends = within_a_minute(move || {
            let marked = MarkedYaml::load_from_str(&text).unwrap();
            let offsets = ByteOffsets::new(&text);
            let entries = marked_entries(&marked[0], &text, &offsets).unwrap();
            entries.iter().map(|entry| entry.end).collect::<Vec<_>>()
        });
        assert_eq!(entry_ends, vec![line_end; SCALE]);
    }

    /// Mappings in the one-line flow tests. The step each test guards against
    /// is costly enough that this many, far below [`SCALE`], would take two to
    /// three times [`within_a_minute`]'s limit in a debug build with the step
    /// put back, while the passing run stays around a second.
    const FLOW_SCALE: usize = 18_000;

    /// Minified JSON holding [`FLOW_SCALE`] mappings with these `entries` each.
    fn flow_mappings_on_one_line(entries: &str) -> String {
        let maps: Vec<String> = (0..FLOW_SCALE)
            .map(|i| format!("\"m{i}\":{{{entries}}}"))
            .collect();
        format!("{{{}}}\n", maps.join(","))
    }

    // Indenting each addition to its mapping's first key's column, as for a
    // block mapping, would scan and write the line up to there per mapping.
    #[test]
    fn adding_a_key_to_many_flow_mappings_on_one_line_scales() {
        let text = flow_mappings_on_one_line("\"a\":1");
        let expected = flow_mappings_on_one_line("\"a\":1,\"b\":2");
        let added = result(&expected);
        let out = within_a_minute(move || apply(&text, &added));
        assert_eq!(out.unwrap(), expected);
    }

    // Finding where each removal and addition goes reads only the mapping's
    // own entries, not the line up to them.
    #[test]
    fn renaming_a_key_in_many_flow_mappings_on_one_line_scales() {
        let text = flow_mappings_on_one_line("\"a\":1");
        let expected = flow_mappings_on_one_line("\"b\":1");
        let renamed = result(&expected);
        let out = within_a_minute(move || apply(&text, &renamed));
        assert_eq!(out.unwrap(), expected);
    }
}
