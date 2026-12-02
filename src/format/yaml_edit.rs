//! Comment-preserving YAML writer.
//!
//! Instead of re-emitting the reconciled tree (which would drop comments), this
//! applies the result onto the *original file text* as minimal byte-span edits,
//! leaving every untouched region -- comments, blank lines, quoting, indentation
//! -- byte-for-byte intact. saphyr's `MarkedYaml` gives the span of each key and
//! value; we splice only the changed ranges.
//!
//! Safety: a wrong edit would corrupt a user's config, so we **re-parse the
//! edited text and refuse to return it unless it parses back to exactly the
//! reconciled `result`**. Any edit we can't make correctly aborts the write.

use std::collections::HashMap;

use indexmap::IndexMap;
use saphyr::{LoadableYamlNode, MarkedYaml, Marker, Scalar, Yaml, YamlData};

use super::yaml::{emit_without_marker, yaml_string, YamlLeaf};
use super::{mostly_crlf, Format, Yaml as YamlCodec};
use crate::error::Error;
use crate::value::Node;

/// Apply `result` onto the original YAML `text`, preserving comments/formatting
/// on untouched regions. Returns `Err(Error::YamlUnsafe)` (caller must not write)
/// when the document can't be edited safely.
pub fn apply(text: &str, result: &Node<YamlLeaf>) -> Result<String, Error> {
    let result_map = result.as_map().ok_or(Error::YamlUnsafe)?;

    // Re-parse the original for both the structural tree (authoritative target)
    // and the marked tree (spans). Anything unsupported refuses here.
    let target = parse_node(text).ok_or(Error::YamlUnsafe)?;
    let target_map = target.as_map().ok_or(Error::YamlUnsafe)?;

    let marked = MarkedYaml::load_from_str(text).map_err(|_| Error::YamlUnsafe)?;
    let mut edits = Vec::new();
    match marked.as_slice() {
        [root] if !root.data.is_null() && target_map.is_empty() => {
            let offsets = ByteOffsets::new(text);
            edits.extend(fill_empty_root(root, text, &offsets, result_map)?);
        }
        [root] if !root.data.is_null() => {
            let offsets = ByteOffsets::new(text);
            diff_map(target_map, result_map, root, text, &offsets, &mut edits)?
        }
        [] | [_] => edits.extend(append_to_empty(text, result_map)),
        _ => return Err(Error::YamlUnsafe),
    }
    let newline = if mostly_crlf(text) { "\r\n" } else { "\n" };
    if newline == "\r\n" {
        for edit in &mut edits {
            edit.text = edit.text.replace('\n', "\r\n");
        }
    }

    let mut out = splice(text, edits).ok_or(Error::YamlUnsafe)?;
    if result_map.is_empty() && !target_map.is_empty() && holds_no_node(&out) {
        // The line helpers split only on LF, so in a file broken by bare CRs a
        // removal can swallow comments; the round-trip cannot see them, and the
        // `{}` would make the over-deletion parse.
        if text.replace("\r\n", "").contains('\r') {
            return Err(Error::YamlUnsafe);
        }
        out = with_empty_mapping(&out, newline);
    }

    // Backstop: the edited text must parse back to exactly the reconciled result.
    match parse_node(&out) {
        Some(ref got) if got == result => Ok(out),
        _ => Err(Error::YamlUnsafe),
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

/// Parse YAML text into a `Node` by the same rules as reading a file.
fn parse_node(text: &str) -> Option<Node<YamlLeaf>> {
    YamlCodec::parse(text.as_bytes()).ok()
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
        insert.push_str(&emit_entry(key, value, 0));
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
    let start = offsets.of(root.span.start).ok_or(Error::YamlUnsafe)?;
    let end = content_end(root, src, offsets).ok_or(Error::YamlUnsafe)?;
    let entries: Vec<String> = rmap
        .iter()
        .map(|(key, value)| emit_entry(key, value, 0))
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
    key_start: usize,
    value: &'a MarkedYaml<'a>,
    value_start: usize,
    value_end: usize,
    /// Where the entry's text ends: past its last line of content, including a
    /// block scalar's trailing blank lines.
    end: usize,
    /// `end`, plus the comment lines after a block collection that are indented
    /// under its key.
    end_with_comments: usize,
}

/// Ordered entries of a marked mapping, or `None` if the node is not a
/// string-keyed mapping or a marker lies outside the text.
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
        let YamlData::Value(Scalar::String(s)) = &k.data else {
            return None;
        };
        let key_start = offsets.of(k.span.start)?;
        let end = line_after(src, offsets, entry_content_end(k, v, src, offsets)?);
        let end_with_comments = if is_block_collection(v, src, offsets)? {
            past_indented_comments(src, offsets, key_start, end)
        } else {
            end
        };
        out.push(MarkedEntry {
            key: s.to_string(),
            key_start,
            value: v,
            value_start: offsets.of(v.span.start)?,
            value_end: offsets.of(v.span.end)?,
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
    if is_empty_leaf(value) {
        empty_value_end(key, value, src, offsets)
    } else {
        content_end(value, src, offsets)
    }
}

/// Byte offset just past the last content of `node`, or `None` if a marker lies
/// outside the text. A block collection's own span runs on to the next token,
/// past any comments and blank lines in between, so its end is taken from its
/// deepest last child instead. A flow collection's span stops just before its
/// closing bracket, which is taken in. An alias to a collection ends with its
/// own `*name`, not at its children.
fn content_end(node: &MarkedYaml, src: &str, offsets: &ByteOffsets) -> Option<usize> {
    let mut node = node;
    loop {
        let span_end = offsets.of(node.span.end)?;
        if is_collection_alias(node) {
            return Some(span_end);
        }
        if src[span_end..].starts_with(['}', ']']) {
            return Some(span_end + 1);
        }
        node = match &node.data {
            YamlData::Mapping(m) => match m.iter().next_back() {
                Some((key, value)) if is_empty_leaf(value) => {
                    return empty_value_end(key, value, src, offsets)
                }
                Some((_, value)) => value,
                None => return Some(span_end),
            },
            YamlData::Sequence(items) => match items.last() {
                Some(item) if is_empty_leaf(item) => {
                    return Some(back_over_comments(src, offsets, offsets.of(item.span.end)?))
                }
                Some(item) => item,
                None => return Some(span_end),
            },
            _ => return Some(span_end),
        };
    }
}

/// Byte offset just past the last token of the entry `key: value`, whose value
/// has no text of its own (`k:`, `k: !!str`, `k: &a`, `? k`), or `None` if a
/// marker lies outside the text. saphyr gives such a value an empty span. When
/// the entry has its own `:` with nothing after it (`k:`, or a bare `:` line),
/// the span sits on that `:`, which ends the entry. Otherwise it can sit at the
/// next token, past comments, so it backs up over them but not above the key.
fn empty_value_end(
    key: &MarkedYaml,
    value: &MarkedYaml,
    src: &str,
    offsets: &ByteOffsets,
) -> Option<usize> {
    let key_end = offsets.of(key.span.end)?;
    let value_pos = offsets.of(value.span.end)?;
    let mut rest = src[value_pos..].chars();
    if rest.next() == Some(':') && rest.next().is_none_or(char::is_whitespace) {
        return Some(value_pos + 1);
    }
    Some(key_end.max(back_over_comments(src, offsets, value_pos)))
}

/// Whether `node` is a scalar, tag or anchor with no text of its own.
fn is_empty_leaf(node: &MarkedYaml) -> bool {
    !matches!(node.data, YamlData::Mapping(_) | YamlData::Sequence(_))
        && node.span.start == node.span.end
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

/// Diff `tmap` → `rmap` for one mapping (whose marked node is `node`), pushing
/// edits. Recurses into mappings non-empty on both sides. A mapping the result
/// empties or fills is re-rendered whole: deleting its last entry would leave
/// `key:`, which reads as null, and an empty `{}` has no entry to add after.
fn diff_map(
    tmap: &IndexMap<String, Node<YamlLeaf>>,
    rmap: &IndexMap<String, Node<YamlLeaf>>,
    node: &MarkedYaml,
    src: &str,
    offsets: &ByteOffsets,
    edits: &mut Vec<Edit>,
) -> Result<(), Error> {
    let entries = marked_entries(node, src, offsets).ok_or(Error::YamlUnsafe)?;
    let mut by_key: HashMap<&str, &MarkedEntry> = HashMap::with_capacity(entries.len());
    for entry in &entries {
        by_key.entry(&entry.key).or_insert(entry);
    }
    let find = |key: &str| by_key.get(key).copied();

    // Removed keys: delete the whole entry line range.
    for (k, _) in tmap {
        if !rmap.contains_key(k) {
            let entry = find(k).ok_or(Error::YamlUnsafe)?;
            edits.push(Edit {
                start: offsets.line_start(entry.key_start),
                end: entry.end_with_comments,
                text: String::new(),
            });
        }
    }

    // Changed / recursed keys.
    for (k, rv) in rmap {
        let Some(tv) = tmap.get(k) else { continue };
        let entry = find(k).ok_or(Error::YamlUnsafe)?;
        match (tv, rv) {
            _ if tv == rv => {}
            (Node::Map(tc), Node::Map(rc)) if !tc.is_empty() && !rc.is_empty() => {
                if is_collection_alias(entry.value) {
                    return Err(Error::YamlUnsafe);
                }
                diff_map(tc, rc, entry.value, src, offsets, edits)?
            }
            (Node::Leaf(_), Node::Leaf(_)) => {
                // Scalar → scalar: replace just the value span (keeps any inline
                // comment, which sits past the value's end).
                edits.push(Edit {
                    start: entry.value_start,
                    end: entry.value_end,
                    text: emit_fragment(&YamlCodec::encode(rv)),
                });
            }
            _ => {
                // A structural change (to/from a block): re-render the whole entry.
                let ind = line_indent(src, offsets, entry.key_start);
                let frag = emit_entry(k, rv, ind);
                edits.push(Edit {
                    start: offsets.line_start(entry.key_start),
                    end: entry.end,
                    text: format!("{frag}\n"),
                });
            }
        }
    }

    // Added keys: one combined insertion after the mapping's last entry.
    let added: Vec<&String> = rmap.keys().filter(|k| !tmap.contains_key(*k)).collect();
    if !added.is_empty() {
        // Need an existing sibling to anchor indentation and insertion point.
        let last = entries.last().ok_or(Error::YamlUnsafe)?;
        let ind = entry_indent(src, offsets, entries[0].key_start);
        let at = last.end_with_comments;
        let mut text = String::new();
        for k in added {
            text.push_str(&emit_entry(k, &rmap[k], ind));
            text.push('\n');
        }
        edits.push(Edit {
            start: at,
            end: at,
            text,
        });
    }

    Ok(())
}

/// Render a single `key: value` entry as YAML, indented by `ind` spaces.
fn emit_entry(key: &str, value: &Node<YamlLeaf>, ind: usize) -> String {
    let mut m = saphyr::Mapping::new();
    m.insert(yaml_string(key.to_string()), YamlCodec::encode(value));
    indent_lines(&emit_fragment(&Yaml::Mapping(m)), ind)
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
    use crate::test_support::within_a_minute;

    /// The reconciled result expressed directly as a YAML document.
    fn result(yaml: &str) -> Node<YamlLeaf> {
        parse_node(yaml).unwrap()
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
        let out = apply("? a\n: &k x: 1\n", &result("a:\n  x: 1\n  y: 2\n")).unwrap();
        assert_eq!(out, "? a\n: &k x: 1\n  y: 2\n");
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
        let out = apply("m:\n  &a\u{3000}b k: 1\n", &result("m:\n  k: 1\n  y: 2\n")).unwrap();
        assert_eq!(out, "m:\n  &a\u{3000}b k: 1\n  y: 2\n");
    }

    #[test]
    fn adds_a_nested_key_before_a_key_added_after_its_mapping() {
        let out = apply("a:\n  x: 1\n", &result("a:\n  x: 1\n  y: 2\nb: 3\n")).unwrap();
        assert_eq!(out, "a:\n  x: 1\n  y: 2\nb: 3\n");
        let out = apply(
            "a:\n  b:\n    x: 1\n",
            &result("a:\n  b:\n    x: 1\n    y: 2\n  c: 4\nd: 5\n"),
        )
        .unwrap();
        assert_eq!(out, "a:\n  b:\n    x: 1\n    y: 2\n  c: 4\nd: 5\n");
        let out = apply(
            "a:\n  b:\n    x: 1\n  # under a\n",
            &result("a:\n  b:\n    x: 1\n    y: 2\n  c: 4\nd: 5\n"),
        )
        .unwrap();
        assert_eq!(
            out,
            "a:\n  b:\n    x: 1\n    y: 2\n  c: 4\n  # under a\nd: 5\n"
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
            &result("s:\n  x: 1\nu:\n  x: 1\nn: 1\n"),
        )
        .unwrap();
        assert_eq!(out, "s: &a\n  x: 1\nu: *a\nn: 1\n");
        let out = apply(
            "a: &x\n  - 1\nm:\n  k: *x\nz: 1\n",
            &result("a: [1]\nm:\n  k: [1]\n  n: 2\nz: 1\n"),
        )
        .unwrap();
        assert_eq!(out, "a: &x\n  - 1\nm:\n  k: *x\n  n: 2\nz: 1\n");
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
            let out = apply(text, &result(edited));
            assert!(matches!(out, Err(Error::YamlUnsafe)), "got: {out:?}");
        }
    }

    #[test]
    fn a_key_added_after_an_alias_lands_above_a_comment_indented_under_it() {
        let out = apply(
            "a: &x\n  p: 1\nb: *x\n  # c\n",
            &result("a:\n  p: 1\nb:\n  p: 1\nn: 1\n"),
        )
        .unwrap();
        assert_eq!(out, "a: &x\n  p: 1\nb: *x\nn: 1\n  # c\n");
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
            &result("k: foo\na:\n  m:\n    foo: 1\n  n: 2\nz: 1\n"),
        )
        .unwrap();
        assert_eq!(
            out,
            "k: &k foo\na:\n  m:\n    *k : 1\n  n: 2\n# about z\nz: 1\n"
        );
    }

    #[test]
    fn adds_nested_subtree() {
        let out = apply("a: 1\n", &result("a: 1\nnew:\n  deep: 2\n")).unwrap();
        assert_eq!(out, "a: 1\nnew:\n  deep: 2\n");
    }

    #[test]
    fn refuses_overlapping_edits() {
        let out = apply("{a: 1, b: 2}\n", &result("b: é€\n"));
        assert!(matches!(out, Err(Error::YamlUnsafe)), "got: {out:?}");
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
}
