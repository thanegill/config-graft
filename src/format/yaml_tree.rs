//! Where every node of a YAML text sits, for the in-place writer.
//!
//! The tree is built from the parser's events, which say what each node is and
//! which anchor and tag it has. They do not say where all of it is: a span
//! leaves out the `-`, `?` and `:` before a node, does not tell its anchor and tag
//! from the node itself, and runs past the end of a quoted scalar. So the text
//! between two nodes, which can hold only those, commas, comments and white
//! space, is read here as well, and every node gets its exact range.
//!
//! A repeated key keeps each of its entries, in the order of the text, and an
//! alias is a node of its own that names the node it stands for.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use saphyr_parser::{Event, Marker, ScalarStyle, Tag};

use super::yaml::events;
use super::BYTE_ORDER_MARK;

/// A YAML text and its nodes, held in one list so that no walk or drop of the
/// tree recurses unless its caller does.
pub(super) struct Tree<'t> {
    pub(super) src: &'t str,
    pub(super) offsets: ByteOffsets,
    nodes: Vec<Placed>,
    root: Option<NodeId>,
    /// Whether some block scalar keeps the blank lines after it (`|+`, `>+`).
    has_keeping_scalar: bool,
}

/// A node of a [`Tree`]. Ids follow the order the nodes start in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct NodeId(usize);

/// One node, with its place in the text as byte offsets.
#[derive(Debug)]
pub(super) struct Placed {
    /// Where the first anchor or tag starts, or else the node itself.
    pub(super) outer: usize,
    /// Just past what comes before the node itself: its last anchor or tag, or
    /// else its `:` or `-`, or else its key.
    pub(super) after: usize,
    /// Where the node itself starts: its first character, a block scalar's
    /// header or an alias's `*`. A node with no text of its own starts and ends
    /// just past what comes before it: its anchor or tag, or else its `:` or
    /// `-`, or else its key.
    pub(super) start: usize,
    /// Just past the node's last character. A block scalar's end takes in the
    /// blank lines after it and the indentation of the line that follows.
    pub(super) end: usize,
    pub(super) tag: Option<PlacedTag>,
    pub(super) content: Content,
}

#[derive(Debug)]
pub(super) struct PlacedTag {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) tag: Tag,
}

#[derive(Debug)]
pub(super) enum Content {
    /// A scalar with no text of its own.
    Empty,
    Scalar {
        text: String,
        style: ScalarStyle,
        /// A literal or folded scalar's header and its lines of content.
        block: Option<BlockScalar>,
    },
    Alias(NodeId),
    Mapping {
        entries: Vec<Entry>,
        layout: Layout,
    },
    Sequence {
        items: Vec<Item>,
        layout: Layout,
    },
}

#[derive(Clone, Debug)]
pub(super) struct BlockScalar {
    pub(super) header_end: usize,
    /// From the line below the header.
    pub(super) lines: Range<usize>,
}

/// How a collection is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layout {
    Block,
    /// Between brackets.
    Flow,
    /// The one entry of a mapping written without braces in a flow sequence
    /// (`[a: 1]`).
    Pair,
}

/// An entry of a mapping.
#[derive(Clone, Copy, Debug)]
pub(super) struct Entry {
    /// Where the entry starts, at an explicit key's `?` or at the key with its
    /// anchor and tag.
    pub(super) start: usize,
    pub(super) key: NodeId,
    /// Just past the `:`, when the entry has one.
    pub(super) colon_end: Option<usize>,
    pub(super) value: NodeId,
}

/// An element of a sequence.
#[derive(Clone, Copy, Debug)]
pub(super) struct Item {
    /// Where the element starts, at its `-` in a block sequence.
    pub(super) start: usize,
    pub(super) node: NodeId,
}

/// The characters that open and close flow collections and separate their
/// entries.
pub(super) const FLOW_INDICATORS: [char; 5] = [',', '[', ']', '{', '}'];

impl<'t> Tree<'t> {
    /// The tree of `src`, or `None` when it does not parse, holds more than one
    /// document, or its text and events do not fit together.
    pub(super) fn read(src: &'t str) -> Option<Self> {
        let mut builder = Builder {
            tree: Tree {
                src,
                offsets: ByteOffsets::new(src),
                nodes: Vec::new(),
                root: None,
                has_keeping_scalar: false,
            },
            open: Vec::new(),
            anchors: HashMap::new(),
            at: 0,
        };
        let mut documents = 0;
        for event in events(src) {
            let (event, span) = event.ok()?;
            let start = builder.tree.offsets.of(span.start)?;
            let span = start..builder.tree.offsets.of(span.end)?;
            match event {
                Event::DocumentStart(explicit) => {
                    documents += 1;
                    if documents > 1 {
                        return None;
                    }
                    if explicit {
                        builder.at = span.end;
                    } else {
                        builder.skip_document_ends();
                    }
                }
                Event::Scalar(text, style, anchor, tag) => {
                    builder.scalar(text.into_owned(), style, anchor, tag.as_deref(), span)?;
                }
                Event::Alias(anchor) => builder.alias(anchor, span.end)?,
                Event::MappingStart(anchor, tag) => {
                    let content = |layout| Content::Mapping {
                        entries: Vec::new(),
                        layout,
                    };
                    builder.open(anchor, tag.as_deref(), &span, '{', content)?;
                }
                Event::SequenceStart(anchor, tag) => {
                    let content = |layout| Content::Sequence {
                        items: Vec::new(),
                        layout,
                    };
                    builder.open(anchor, tag.as_deref(), &span, '[', content)?;
                }
                Event::MappingEnd | Event::SequenceEnd => builder.close()?,
                Event::StreamStart | Event::StreamEnd | Event::DocumentEnd | Event::Nothing => {}
            }
        }
        Some(builder.tree)
    }

    /// The document's root, or `None` for a text that holds no document.
    pub(super) fn root(&self) -> Option<NodeId> {
        self.root
    }

    /// The end of the literal or folded scalar the text writes last.
    pub(super) fn last_block_scalar_end(&self) -> Option<usize> {
        let is_block =
            |node: &&Placed| matches!(node.content, Content::Scalar { block: Some(_), .. });
        self.nodes.iter().rev().find(is_block).map(|node| node.end)
    }

    /// `at`, the start of a line, or, in a text with a scalar that keeps the blank
    /// lines after it (`|+`), the start of the next line that is not blank. There
    /// blank lines go with what is above them: left behind by something dropped, or
    /// below something moved, they could become part of such a scalar.
    pub(super) fn past_kept_lines(&self, at: usize) -> usize {
        if !self.has_keeping_scalar {
            return at;
        }
        let rest = self.src[at..].trim_start_matches([' ', '\t', '\r', '\n']);
        if rest.is_empty() {
            return self.src.len();
        }
        let next = self.offsets.line_start(self.src.len() - rest.len());
        next.max(at)
    }

    /// Byte offset just past the line that `content_end` ends. A block scalar ends
    /// after the indentation of the line that follows it, so a `content_end` with
    /// only spaces before it on its line ends where that line starts.
    pub(super) fn line_after(&self, content_end: usize) -> usize {
        let start = self.offsets.line_start(content_end);
        if self.src[start..content_end].bytes().all(|b| b == b' ') {
            start
        } else {
            self.offsets.line_end(content_end)
        }
    }

    pub(super) fn node(&self, id: NodeId) -> &Placed {
        &self.nodes[id.0]
    }

    /// `id`, or the node it is an alias to.
    pub(super) fn resolved_id(&self, id: NodeId) -> NodeId {
        match self.node(id).content {
            Content::Alias(target) => target,
            _ => id,
        }
    }

    /// The node [`Tree::resolved_id`] names.
    pub(super) fn resolved(&self, id: NodeId) -> &Placed {
        self.node(self.resolved_id(id))
    }

    /// Each alias, in order: where it is, and the node it stands for.
    pub(super) fn aliases(&self) -> impl Iterator<Item = (usize, NodeId)> + '_ {
        self.nodes.iter().filter_map(|node| match node.content {
            Content::Alias(target) => Some((node.start, target)),
            _ => None,
        })
    }

    /// The scalar `id` is or is an alias to, as the reader holds one before it
    /// resolves it (see [`resolved`](super::yaml::resolved)); `None` for a
    /// collection.
    pub(super) fn scalar(&self, id: NodeId) -> Option<saphyr::Yaml<'_>> {
        let node = self.resolved(id);
        let (text, style) = match &node.content {
            Content::Empty => ("", ScalarStyle::Plain),
            Content::Scalar { text, style, .. } => (text.as_str(), *style),
            _ => return None,
        };
        let tag = node.tag.as_ref().map(|placed| Cow::Borrowed(&placed.tag));
        Some(saphyr::Yaml::Representation(
            Cow::Borrowed(text),
            style,
            tag,
        ))
    }
}

impl Placed {
    pub(super) fn is_empty_scalar(&self) -> bool {
        matches!(self.content, Content::Empty)
    }

    /// Whether the node is a mapping or sequence written between brackets.
    pub(super) fn is_flow_collection(&self) -> bool {
        self.layout() == Some(Layout::Flow)
    }

    pub(super) fn is_block_collection(&self) -> bool {
        self.layout() == Some(Layout::Block)
    }

    /// How a mapping or sequence is written, `None` for any other node, an
    /// alias to one included.
    pub(super) fn layout(&self) -> Option<Layout> {
        match self.content {
            Content::Mapping { layout, .. } | Content::Sequence { layout, .. } => Some(layout),
            _ => None,
        }
    }
}

/// The byte offsets of a text's chars (plus its length) and of its line breaks.
///
/// saphyr's `Marker::index` counts chars, so every marker is translated here
/// before it is used to slice the text. The line breaks (a line feed, a carriage
/// return or both) find a line's bounds without scanning the line: every entry of
/// a flow mapping written on one line asks for the bounds of that same line.
pub(super) struct ByteOffsets {
    chars: Vec<usize>,
    /// The last byte of each line break.
    line_breaks: Vec<usize>,
    /// Where each line starts, past any byte-order marks that open it. The parser
    /// takes those before a document, and gives them no width.
    line_starts: Vec<usize>,
}

impl ByteOffsets {
    pub(super) fn new(text: &str) -> Self {
        let line_breaks: Vec<usize> = text
            .match_indices(['\r', '\n'])
            .map(|(byte, _)| byte)
            .filter(|&byte| !text[byte..].starts_with("\r\n"))
            .collect();
        let past_marks = |start: usize| {
            let line = &text[start..];
            start + line.len() - line.trim_start_matches(BYTE_ORDER_MARK).len()
        };
        Self {
            chars: text
                .char_indices()
                .map(|(byte, _)| byte)
                .chain([text.len()])
                .collect(),
            line_starts: [0]
                .into_iter()
                .chain(line_breaks.iter().map(|&at| at + 1))
                .map(past_marks)
                .collect(),
            line_breaks,
        }
    }

    pub(super) fn of(&self, marker: Marker) -> Option<usize> {
        self.chars.get(marker.index()).copied()
    }

    /// Byte index of the start of the line containing `idx`.
    pub(super) fn line_start(&self, idx: usize) -> usize {
        let line = self.line_breaks.partition_point(|&at| at < idx);
        self.line_starts[line].min(idx)
    }

    /// Byte index past the line break ending the line containing `idx` (or EOF).
    pub(super) fn line_end(&self, idx: usize) -> usize {
        let breaks_before = self.line_breaks.partition_point(|&at| at < idx);
        match self.line_breaks.get(breaks_before) {
            Some(at) => at + 1,
            None => self.chars[self.chars.len() - 1],
        }
    }
}

/// A [`Tree`] being built, one event at a time.
struct Builder<'t> {
    tree: Tree<'t>,
    /// The collections not yet closed, each with the key read last when its
    /// value is still to come.
    open: Vec<(NodeId, Option<PendingKey>)>,
    /// The node each of the parser's anchor numbers names.
    anchors: HashMap<usize, NodeId>,
    /// Just past the last character that belongs to a node read so far, or to
    /// an indicator, anchor or tag.
    at: usize,
}

#[derive(Clone, Copy)]
struct PendingKey {
    start: usize,
    key: NodeId,
}

/// Where a node about to be read belongs.
#[derive(Clone, Copy)]
enum Role {
    Root,
    Item {
        start: Option<usize>,
    },
    Key {
        start: Option<usize>,
    },
    Value {
        key: PendingKey,
        colon_end: Option<usize>,
    },
}

impl<'t> Builder<'t> {
    fn rest(&self) -> &'t str {
        &self.tree.src[self.at..]
    }

    /// Moves past white space, line breaks and comments.
    fn skip_blanks(&mut self) {
        self.at = self.tree.src.len() - self.rest().after_blanks().len();
    }

    /// Moves past each `...` before a document that starts without a `---`.
    fn skip_document_ends(&mut self) {
        loop {
            let before = self.at;
            self.skip_blanks();
            let after = self.rest().strip_prefix("...");
            if !after
                .is_some_and(|after| after.is_empty() || after.starts_with([' ', '\t', '\r', '\n']))
            {
                self.at = before;
                return;
            }
            self.at += "...".len();
        }
    }

    /// Moves past blanks and then `indicator`, if it comes next.
    fn take(&mut self, indicator: char) -> bool {
        let before = self.at;
        self.skip_blanks();
        if self.rest().starts_with(indicator) {
            self.at += indicator.len_utf8();
            return true;
        }
        self.at = before;
        false
    }

    /// Whether the character after the next one ends a `:` or `?` indicator:
    /// white space or the end of the text, or in a flow collection one of
    /// [`FLOW_INDICATORS`] too.
    fn next_stands_alone(&self, in_flow: bool) -> bool {
        self.rest().chars().nth(1).is_none_or(|next| {
            matches!(next, ' ' | '\t' | '\r' | '\n') || (in_flow && FLOW_INDICATORS.contains(&next))
        })
    }

    /// Moves past what comes before the next node in the collection holding it:
    /// a comma, a `-`, a `?` or a `:`. `has_text` is whether that node has any
    /// text, anchor or tag of its own.
    fn enter(&mut self, has_text: bool) -> Option<Role> {
        let Some(&(parent, pending)) = self.open.last() else {
            return Some(Role::Root);
        };
        let (layout, is_first, is_mapping) = match &self.tree.node(parent).content {
            Content::Mapping { entries, layout } => (*layout, entries.is_empty(), true),
            Content::Sequence { items, layout } => (*layout, items.is_empty(), false),
            _ => return None,
        };
        let in_flow = layout != Layout::Block;
        if let Some(key) = pending {
            let before = self.at;
            self.skip_blanks();
            let has_colon =
                self.rest().starts_with(':') && (has_text || self.next_stands_alone(in_flow));
            if has_colon {
                self.at += 1;
            } else if has_text {
                return None;
            } else {
                self.at = before;
            }
            let colon_end = has_colon.then_some(self.at);
            return Some(Role::Value { key, colon_end });
        }
        if layout == Layout::Flow && !is_first && !self.take(',') {
            return None;
        }
        if !is_mapping {
            if in_flow {
                return Some(Role::Item { start: None });
            }
            return self.take('-').then(|| Role::Item {
                start: Some(self.at - 1),
            });
        }
        self.skip_blanks();
        if self.rest().starts_with('?') && self.next_stands_alone(in_flow) {
            self.at += 1;
            return Some(Role::Key {
                start: Some(self.at - 1),
            });
        }
        Some(Role::Key { start: None })
    }

    /// Reads the node's anchor and tag, then moves to where the node itself
    /// starts, unless it has no text.
    fn node(
        &mut self,
        anchor: usize,
        tag: Option<&Tag>,
        has_text: bool,
        content: Content,
    ) -> Option<Placed> {
        let mut outer = None;
        let mut placed_tag = None;
        for _ in 0..usize::from(anchor != 0) + usize::from(tag.is_some()) {
            self.skip_blanks();
            let start = self.at;
            outer.get_or_insert(start);
            let length = self.rest().property_len()?;
            if self.rest().starts_with('!') {
                placed_tag = Some(PlacedTag {
                    start,
                    end: start + length,
                    tag: tag?.clone(),
                });
            }
            self.at += length;
        }
        let after = self.at;
        if has_text {
            self.skip_blanks();
        }
        Some(Placed {
            outer: outer.unwrap_or(self.at),
            after,
            start: self.at,
            end: self.at,
            tag: placed_tag,
            content,
        })
    }

    /// Adds `node`, which stands in its collection as `role`, and gives the
    /// parser's `anchor` number its id.
    fn add(&mut self, role: Role, node: Placed, anchor: usize) -> Option<NodeId> {
        let id = NodeId(self.tree.nodes.len());
        let outer = node.outer;
        self.tree.nodes.push(node);
        if anchor != 0 {
            self.anchors.insert(anchor, id);
        }
        let parent = self.open.last().map(|&(parent, _)| parent);
        match role {
            Role::Root => self.tree.root = Some(id),
            Role::Item { start } => match &mut self.tree.nodes[parent?.0].content {
                Content::Sequence { items, .. } => items.push(Item {
                    start: start.unwrap_or(outer),
                    node: id,
                }),
                _ => return None,
            },
            Role::Key { start } => {
                self.open.last_mut()?.1 = Some(PendingKey {
                    start: start.unwrap_or(outer),
                    key: id,
                });
            }
            Role::Value { key, colon_end } => {
                self.open.last_mut()?.1 = None;
                match &mut self.tree.nodes[parent?.0].content {
                    Content::Mapping { entries, .. } => entries.push(Entry {
                        start: key.start,
                        key: key.key,
                        colon_end,
                        value: id,
                    }),
                    _ => return None,
                }
            }
        }
        Some(id)
    }

    fn scalar(
        &mut self,
        text: String,
        style: ScalarStyle,
        anchor: usize,
        tag: Option<&Tag>,
        span: Range<usize>,
    ) -> Option<()> {
        // Only a missing node is a plain scalar without text; the span of one with no
        // anchor or tag is another token's.
        let is_empty = style == ScalarStyle::Plain && text.is_empty();
        let role = self.enter(!is_empty || anchor != 0 || tag.is_some())?;
        if is_empty {
            let node = self.node(anchor, tag, false, Content::Empty)?;
            self.add(role, node, anchor)?;
            return Some(());
        }
        let mut node = self.node(anchor, tag, true, Content::Empty)?;
        if node.outer != span.start {
            return None;
        }
        let mut block = None;
        node.end = match style {
            ScalarStyle::Plain => span.end,
            ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted => {
                node.start + quoted_len(self.rest())?
            }
            ScalarStyle::Literal | ScalarStyle::Folded if self.rest().starts_with(['|', '>']) => {
                let header = self.rest();
                let length = header.find([' ', '\t', '\r', '\n']).unwrap_or(header.len());
                self.tree.has_keeping_scalar |= header[..length].contains('+');
                let header_end = node.start + length;
                let first_line = self.tree.offsets.line_end(header_end);
                block = Some(BlockScalar {
                    header_end,
                    lines: first_line..span.end.max(first_line),
                });
                span.end
            }
            _ => return None,
        };
        self.at = node.end;
        node.content = Content::Scalar { text, style, block };
        self.add(role, node, anchor)?;
        Some(())
    }

    fn alias(&mut self, anchor: usize, end: usize) -> Option<()> {
        let target = *self.anchors.get(&anchor)?;
        let role = self.enter(true)?;
        let mut node = self.node(0, None, true, Content::Alias(target))?;
        if !self.rest().starts_with('*') {
            return None;
        }
        node.end = end;
        self.at = end;
        self.add(role, node, 0)?;
        Some(())
    }

    fn open(
        &mut self,
        anchor: usize,
        tag: Option<&Tag>,
        span: &Range<usize>,
        bracket: char,
        content: impl FnOnce(Layout) -> Content,
    ) -> Option<()> {
        let parent = self.open.last().map(|&(parent, _)| self.tree.node(parent));
        let in_flow_sequence = parent.is_some_and(|parent| {
            matches!(
                parent.content,
                Content::Sequence {
                    layout: Layout::Flow,
                    ..
                }
            )
        });
        let role = self.enter(true)?;
        let mut node = self.node(anchor, tag, true, Content::Empty)?;
        // A flow collection's event runs past its bracket. Any other ends where the
        // node starts, though its first key may open with a bracket too, or spans the
        // `?` of a pair.
        let layout = if span.end > node.start && self.rest().starts_with(bracket) {
            self.at += 1;
            Layout::Flow
        } else if in_flow_sequence {
            Layout::Pair
        } else {
            Layout::Block
        };
        node.content = content(layout);
        let id = self.add(role, node, anchor)?;
        self.open.push((id, None));
        Some(())
    }

    fn close(&mut self) -> Option<()> {
        let (id, pending) = self.open.pop()?;
        if pending.is_some() {
            return None;
        }
        let close = match self.tree.node(id).content {
            Content::Mapping {
                layout: Layout::Flow,
                ..
            } => Some('}'),
            Content::Sequence {
                layout: Layout::Flow,
                ..
            } => Some(']'),
            _ => None,
        };
        if let Some(close) = close {
            self.take(',');
            if !self.take(close) {
                return None;
            }
        }
        self.tree.nodes[id.0].end = self.at;
        Some(())
    }
}

/// A piece of a YAML text, read by hand.
pub(super) trait YamlStr {
    /// The text from its first character that is not white space, a line break, a
    /// byte-order mark or in a comment.
    fn after_blanks(&self) -> &str;

    /// The length of the anchor or tag the text opens with, if it opens with one.
    fn property_len(&self) -> Option<usize>;
}

impl YamlStr for str {
    fn after_blanks(&self) -> &str {
        let mut rest = self;
        loop {
            rest = rest.trim_start_matches([' ', '\t', '\r', '\n', BYTE_ORDER_MARK]);
            let Some(comment) = rest.strip_prefix('#') else {
                return rest;
            };
            rest = comment.trim_start_matches(|c| c != '\r' && c != '\n');
        }
    }

    fn property_len(&self) -> Option<usize> {
        let ends = |c: char| {
            matches!(c, ' ' | '\t' | '\r' | '\n' | BYTE_ORDER_MARK) || FLOW_INDICATORS.contains(&c)
        };
        if self.starts_with("!<") {
            return Some(self.find('>')? + 1);
        }
        self.starts_with(['&', '!'])
            .then(|| self.find(ends).unwrap_or(self.len()))
    }
}

/// The length of the quoted scalar `text` opens with, its quotes included.
fn quoted_len(text: &str) -> Option<usize> {
    let quote = text.chars().next()?;
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && quote == '"' {
            chars.next();
        } else if c == quote {
            if quote == '\'' && chars.next_if(|&(_, next)| next == quote).is_some() {
                continue;
            }
            return Some(at + 1);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use super::*;
    use crate::format::yaml::{key_string, resolved, YamlLeaf};
    use crate::format::{Format, Yaml};
    use crate::value::{CanonicalF64, Node};

    /// What `id` holds, by the reader's own rules for keys and scalars.
    fn value(tree: &Tree, id: NodeId) -> Option<Node<YamlLeaf>> {
        match &tree.resolved(id).content {
            Content::Mapping { entries, .. } => {
                let mut last = IndexMap::new();
                for entry in entries {
                    let key = tree.scalar(entry.key)?;
                    let saphyr::Yaml::Value(key) = &*resolved(&key) else {
                        return None;
                    };
                    let key = key_string(key).ok()?;
                    last.shift_remove(&key);
                    last.insert(key, entry.value);
                }
                last.into_iter()
                    .map(|(key, id)| Some((key, value(tree, id)?)))
                    .collect::<Option<_>>()
                    .map(Node::Map)
            }
            Content::Sequence { items, .. } => items
                .iter()
                .map(|item| value(tree, item.node))
                .collect::<Option<_>>()
                .map(Node::Array),
            _ => {
                let scalar = tree.scalar(id)?;
                let saphyr::Yaml::Value(scalar) = &*resolved(&scalar) else {
                    return None;
                };
                Some(Node::Leaf(match scalar {
                    saphyr::Scalar::Null => YamlLeaf::Null,
                    saphyr::Scalar::Boolean(b) => YamlLeaf::Bool(*b),
                    saphyr::Scalar::Integer(i) => YamlLeaf::Int(*i),
                    saphyr::Scalar::FloatingPoint(f) => {
                        YamlLeaf::Float(CanonicalF64(f.into_inner()))
                    }
                    saphyr::Scalar::String(s) => YamlLeaf::String(s.to_string()),
                }))
            }
        }
    }

    /// The keys of `node` in order, which its equality leaves out.
    fn key_order(node: &Node<YamlLeaf>, keys: &mut Vec<String>) {
        match node {
            Node::Map(map) => {
                for (key, value) in map {
                    keys.push(key.clone());
                    key_order(value, keys);
                }
            }
            Node::Array(items) => items.iter().for_each(|item| key_order(item, keys)),
            Node::Leaf(_) => {}
        }
    }

    /// Checks that a text the reader takes has a tree that holds the same
    /// values, whose nodes lie in order inside the ones holding them and whose
    /// scalars, quoted or on one line, read alone as they do in the document.
    /// Returns whether the reader takes it.
    fn assert_agrees(text: &str) -> bool {
        let Ok(read) = Yaml::parse(text.as_bytes()) else {
            return false;
        };
        let text = text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text);
        let tree = Tree::read(text).unwrap_or_else(|| panic!("no tree of {text:?}"));
        let Some(root) = tree
            .root()
            .filter(|&root| !tree.node(root).is_empty_scalar())
        else {
            let holds_nothing = read == Node::empty_map() || read == Node::Leaf(YamlLeaf::Null);
            assert!(holds_nothing, "{text:?}: {read:?}");
            return true;
        };
        let held = value(&tree, root).unwrap_or_else(|| panic!("no value for {text:?}"));
        assert_eq!(held, read, "{text:?}");
        let (mut held_keys, mut read_keys) = (Vec::new(), Vec::new());
        key_order(&held, &mut held_keys);
        key_order(&read, &mut read_keys);
        assert_eq!(held_keys, read_keys, "{text:?}");
        for index in 0..tree.nodes.len() {
            let node = tree.node(NodeId(index));
            assert!(
                node.outer <= node.start && node.start <= node.end,
                "{node:?} in {text:?}"
            );
            let mut children = Vec::new();
            match &node.content {
                Content::Mapping { entries, .. } => {
                    for entry in entries {
                        let (key, value) = (tree.node(entry.key), tree.node(entry.value));
                        assert!(
                            entry.start <= key.outer && key.end <= value.outer,
                            "{entry:?} in {text:?}"
                        );
                        if let Some(end) = entry.colon_end {
                            assert_eq!(&text[end - 1..end], ":", "{entry:?} in {text:?}");
                            assert!(key.end < end && end <= value.outer, "{text:?}");
                        }
                        children.push((entry.start, value.end));
                    }
                }
                Content::Sequence { items, .. } => {
                    children.extend(
                        items
                            .iter()
                            .map(|item| (item.start, tree.node(item.node).end)),
                    );
                }
                Content::Scalar {
                    block: None, style, ..
                } => {
                    let alone = &text[node.start..node.end];
                    let is_quoted = *style != ScalarStyle::Plain;
                    if is_quoted || !(alone.contains(['\r', '\n']) || alone.ends_with(':')) {
                        let alone = format!("- {alone}\n");
                        let read = Tree::read(&alone).unwrap_or_else(|| panic!("{alone:?}"));
                        let read = &read.nodes[1].content;
                        assert_eq!(
                            format!("{read:?}"),
                            format!("{:?}", node.content),
                            "{text:?}"
                        );
                    }
                }
                _ => {}
            }
            let within = children.first().is_none_or(|first| first.0 >= node.start)
                && children.last().is_none_or(|last| last.1 <= node.end)
                && children.windows(2).all(|pair| pair[0].1 <= pair[1].0);
            assert!(within, "{node:?} in {text:?}");
        }
        true
    }

    #[test]
    fn a_node_is_placed_where_its_text_is() {
        let text = "a: &x !!str 'it''s' # c\n? - |\n    t\n\n: [ b : 1, &y {c, d: }, *x, ]\na:\n";
        let tree = Tree::read(text).unwrap();
        let place = |id: NodeId| {
            let node = tree.node(id);
            (&text[node.outer..node.start], &text[node.start..node.end])
        };
        let Content::Mapping { entries, .. } = &tree.node(tree.root().unwrap()).content else {
            panic!("{text:?} is a mapping");
        };
        assert_eq!(entries.len(), 3);
        assert_eq!(place(entries[0].key), ("", "a"));
        assert_eq!(place(entries[0].value), ("&x !!str ", "'it''s'"));
        assert!(text[entries[1].start..].starts_with("? - |"));
        assert_eq!(place(entries[1].key), ("", "- |\n    t\n\n"));
        let value = entries[1].value;
        assert_eq!(place(value), ("", "[ b : 1, &y {c, d: }, *x, ]"));
        let Content::Sequence { items, .. } = &tree.node(value).content else {
            panic!("{value:?} is a sequence");
        };
        let items: Vec<_> = items.iter().map(|item| place(item.node)).collect();
        assert_eq!(items, [("", "b : 1"), ("&y ", "{c, d: }"), ("", "*x")]);
        assert_eq!(place(entries[2].value), ("", ""));
        assert_eq!(entries[2].colon_end, Some(text.len() - 1));
    }

    #[test]
    fn the_tree_agrees_with_the_reader() {
        for text in [
            "# c\n",
            "---\n",
            "--- # c\n...\n",
            "...\n# c\na: 1\n",
            "...\n--- &a\nb: 1\n",
            "%YAML 1.2\n--- !!map\n&k a: 1\n",
            "--- {a: 1}\n...\n# c\n",
            "\u{feff}a: 1\n",
            "\u{feff}\u{feff}a: 1\n",
            "# c\n\u{feff}a: 1\n",
            "# c\n\u{feff}\n# d\n\u{feff}--- # e\na: 1\n",
            "a: 1\nb: 2\n\"a\": 3\n",
            "{\"b\":1,\"a\":1,\"b\":2}\n",
            "{a: 1, !!str }\n",
            "a: &x {p: 1}\nb: *x\nc:\n  <<: *x\n  d: *x\n",
            "k: &k v\n*k : 1\n",
            "a: !<x,y> 1\nb: &a b\na: 2\n",
            "? a\n? b\n: \n? c\n: &x\n# c\nd:\n",
            "a: !!str\n:b: 1\n",
            "?x: 1\n?,y: {?z: 2, :w: 3}\n",
            "? a\n:b: 1\n",
            "? a\n:,b: 1\n",
            "a: [? b : c, d: e, 'f':g, ? k]\n",
            "a: [p: {x: 1, y}, [b, &q c: {d, e: [f: {}]}], ]\n",
            "a: [b -, {c: d -}]\ne:\t-1\n",
            "a: \"x\\\" # y\"  # c\nb: 'x'' # y'  # c\n",
            "a: |2-\n   x\n\n\nb: >+ # c\n  y\n\n",
            "a:\n- - b\n  - |\n   x\n  -\n- ? c\n  : - d\n",
            "a: x\n  y # c\nb: {c: x\n  y}\n",
            "a:\r\n  - b\r\n  # c\r\n  - d\r\n",
            "a: 1\r# c\rb: 2\r",
            "\u{e9}\u{1f600}: '\u{e9}' # \u{e9}\nb: \u{e9}\n",
        ] {
            assert!(assert_agrees(text), "{text:?} is not read");
        }
    }

    #[test]
    fn the_tree_agrees_with_the_reader_on_a_root_that_is_a_scalar() {
        let mut read = 0;
        for before in [
            "",
            "\n",
            "# c\n",
            "---\n",
            "--- ",
            "--- # c\n",
            "...\n",
            "...\n# c\n...\n",
            "\u{feff}",
        ] {
            for properties in ["", "&x ", "!!str ", "&x\n!!str\n"] {
                for scalar in [
                    "x",
                    "x\n y",
                    "...x",
                    "~",
                    "1",
                    "'it''s'",
                    "\"q \\\" #\"",
                    "'a\n  b'",
                    "|\n  a",
                    "|\n  a\n\n  b",
                    "| # c\n  a",
                    ">\n  folded text",
                    ">-\n {a",
                    "|+\n  a\n",
                    "|",
                    "|2",
                ] {
                    for after in ["", "\n", "\n\n", "\n# c", "\n...\n", " # c\n"] {
                        let text = format!("{before}{properties}{scalar}{after}");
                        read += usize::from(assert_agrees(&text));
                    }
                }
            }
        }
        assert!(read > 2_000, "only {read} of the documents were read");
    }

    /// A small xorshift generator: the documents have to be the same every run.
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }

        fn pick(&mut self, from: &[&'static str]) -> &'static str {
            from[self.below(from.len())]
        }

        fn scalar(&mut self) -> &'static str {
            self.pick(&[
                "1",
                "0x1F",
                "True",
                "null",
                "~",
                "x y",
                "a#b",
                "'it''s # q'",
                "\"q \\\" #\"",
                "\"\"",
                "*x",
                "*y",
                "-1.5",
                ":a",
                "- ",
                "",
            ])
        }

        fn properties(&mut self) -> &'static str {
            self.pick(&[
                "",
                "",
                "",
                "",
                "",
                "",
                "&x ",
                "&y ",
                "!!str ",
                "&x !!str ",
                "!!map &y ",
            ])
        }

        fn key(&mut self) -> &'static str {
            self.pick(&[
                "a", "b", "c", "'a'", "\"b\"", "<<", "200", "true", "k k", "*x ",
            ])
        }

        fn line_end(&mut self) -> &'static str {
            self.pick(&["\n", "\n", "\n", " # c\n", "\n\n", "\n  # c ' \"\n"])
        }

        fn flow(&mut self, depth: usize, out: &mut String) {
            out.push_str(self.properties());
            let gap = self.pick(&["", " ", "\n     ", " # c\n     "]);
            let count = self.below(4);
            match if depth == 0 { 0 } else { self.below(4) } {
                0 | 1 => out.push_str(self.scalar()),
                2 => {
                    out.push('[');
                    for _ in 0..count {
                        out.push_str(gap);
                        match self.below(4) {
                            0 => {
                                out.push_str(self.pick(&["p: ", "'p' : "]));
                                self.flow(depth - 1, out);
                            }
                            1 => {
                                out.push_str("? ");
                                self.flow(depth - 1, out);
                            }
                            _ => self.flow(depth - 1, out),
                        }
                        out.push_str(self.pick(&[",", ", ", " ,"]));
                    }
                    out.push(']');
                }
                _ => {
                    out.push('{');
                    for _ in 0..count {
                        out.push_str(gap);
                        out.push_str(self.pick(&["", "", "", "? ", "&x "]));
                        out.push_str(self.key());
                        out.push_str(self.pick(&[": ", ": ", ": ", ":", " : ", ""]));
                        self.flow(depth - 1, out);
                        out.push_str(self.pick(&[",", ", ", " ,"]));
                    }
                    out.push('}');
                }
            }
        }

        /// A value after a `:` or `-` at `indent`, through the end of its line.
        fn block_value(&mut self, indent: usize, depth: usize, out: &mut String) {
            match self.below(if depth == 0 { 3 } else { 6 }) {
                0 => {
                    out.push(' ');
                    out.push_str(self.properties());
                    out.push_str(self.scalar());
                    out.push_str(self.line_end());
                }
                1 => {
                    out.push(' ');
                    self.flow(2, out);
                    out.push_str(self.line_end());
                }
                2 => {
                    out.push(' ');
                    out.push_str(self.properties());
                    out.push_str(self.pick(&["|", ">", "|-", ">+", "|2", "| # c"]));
                    for _ in 0..self.below(3) {
                        out.push('\n');
                        out.push_str(&" ".repeat(indent + 2));
                        out.push_str(self.pick(&["text", "{x", "# no comment", "", " deeper"]));
                    }
                    out.push_str(self.pick(&["\n", "\n\n"]));
                }
                _ => {
                    out.push(' ');
                    out.push_str(self.properties());
                    out.push_str(self.line_end());
                    let deeper = indent + 1 + self.below(3);
                    self.block(deeper, depth - 1, out);
                }
            }
        }

        fn block(&mut self, indent: usize, depth: usize, out: &mut String) {
            let is_sequence = self.below(2) == 0;
            for _ in 0..1 + self.below(3) {
                out.push_str(&" ".repeat(indent));
                if is_sequence {
                    out.push('-');
                    if depth > 0 && self.below(3) == 0 {
                        out.push(' ');
                        let mut inner = String::new();
                        self.block(indent + 2, depth - 1, &mut inner);
                        out.push_str(inner.trim_start_matches(' '));
                        continue;
                    }
                } else {
                    let explicit = self.below(8) == 0;
                    out.push_str(if explicit { "? " } else { "" });
                    out.push_str(self.pick(&["", "", "", "", "&x ", "!!str "]));
                    out.push_str(self.key());
                    if explicit {
                        out.push_str(self.line_end());
                        if self.below(3) == 0 {
                            continue;
                        }
                        out.push_str(&" ".repeat(indent));
                    }
                    out.push(':');
                }
                self.block_value(indent, depth, out);
            }
        }
    }

    #[test]
    fn the_tree_agrees_with_the_reader_on_random_documents() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        let mut read = 0;
        for _ in 0..60_000 {
            let mut text = String::new();
            text.push_str(random.pick(&["", "", "", "", "\u{feff}", "---\n", "# c\n"]));
            random.block(0, 3, &mut text);
            match random.below(8) {
                0 => text = text.replace('\n', "\r\n"),
                1 => text.truncate(text.trim_end().len()),
                _ => {}
            }
            read += usize::from(assert_agrees(&text));
        }
        assert!(read > 5_000, "only {read} of the documents were read");
    }

    #[test]
    #[ignore = "needs the corpora; run by the `corpus` flake check"]
    fn the_tree_agrees_with_the_reader_on_the_corpora() {
        let (mut read, mut disagreeing) = (0, Vec::new());
        for var in ["CORPUS_YAML_TEST_SUITE", "CORPUS_SCHEMASTORE"] {
            let root = std::env::var_os(var).unwrap_or_else(|| panic!("{var} is unset"));
            let mut pending = vec![std::path::PathBuf::from(root)];
            while let Some(dir) = pending.pop() {
                for entry in std::fs::read_dir(&dir).unwrap() {
                    let entry = entry.unwrap();
                    let (path, kind) = (entry.path(), entry.file_type().unwrap());
                    let is_yaml = path
                        .extension()
                        .is_some_and(|extension| extension == "yaml" || extension == "yml");
                    if kind.is_dir() {
                        pending.push(path);
                    } else if kind.is_file() && is_yaml {
                        let text = std::fs::read_to_string(&path).unwrap();
                        match std::panic::catch_unwind(|| assert_agrees(&text)) {
                            Ok(is_read) => read += usize::from(is_read),
                            Err(_) => disagreeing.push(path),
                        }
                    }
                }
            }
        }
        assert_eq!(disagreeing, Vec::<std::path::PathBuf>::new());
        assert_eq!(read, 1612);
    }

    #[test]
    fn line_bounds_match_the_lines_of_the_text_at_every_offset() {
        for lines in [
            &[""][..],
            &["\n", ""],
            &["a"],
            &["ab\n", "\n", "cd"],
            &["\n", "x\r\n", "y\n", "\n", ""],
            &["a\r", "\r", "b\r\n", "c\r", ""],
        ] {
            let text = lines.concat();
            let offsets = ByteOffsets::new(&text);
            let mut start = 0;
            for line in lines {
                let end = start + line.len();
                let last_line = end == text.len() && !line.ends_with(['\r', '\n']);
                for idx in start..end + usize::from(last_line) {
                    let bounds = (offsets.line_start(idx), offsets.line_end(idx));
                    assert_eq!(bounds, (start, end), "{text:?} at {idx}");
                }
                start = end;
            }
        }
    }
}
