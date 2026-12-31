//! Comment-preserving YAML writer.
//!
//! Instead of re-emitting the reconciled tree (which would drop comments), this
//! applies the result onto the *original file text* as minimal byte-span edits,
//! leaving every untouched region -- comments, blank lines, quoting, indentation
//! -- byte-for-byte intact. [`Tree`] says where each key and value is; only the
//! changed ranges are spliced.
//!
//! Safety: a wrong edit would corrupt a user's config, so the edited text is
//! **re-parsed and refused unless it parses back to exactly the reconciled
//! `result`** (by [`EditsInPlace::reads_back`](super::EditsInPlace::reads_back),
//! which [`write_in_place`](super::write_in_place) runs on every edit). Any edit
//! we can't make correctly aborts the write.

use std::collections::{BTreeSet, HashMap};
use std::mem;
use std::ops::Range;

use indexmap::IndexMap;
use saphyr::Yaml;

use super::yaml::{
    emit_without_marker, read_key, yaml_string, KeyKind, YamlLeaf, MAX_IMPLICIT_KEY_CHARS,
};
use super::yaml_match::longest_run;
use super::yaml_spell::{
    key_of, key_tag, written_plain, Form, KeySpellings, KeyTag, Origin, Source,
};
use super::yaml_tree::{ByteOffsets, Content, Layout, NodeId, Placed, Tree};
use super::{mostly_crlf, EditsInPlace, Format, Written, Yaml as YamlCodec, BYTE_ORDER_MARK};
use crate::error::{Error, Refusal};
use crate::reconcile::{origins, Pairing};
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
    pairing: &Pairing,
) -> Result<String, Error> {
    let result_map = result
        .as_map()
        .ok_or_else(|| refuse("the result is not a mapping"))?;
    let target_map = target
        .as_map()
        .ok_or_else(|| refuse("the target is not a mapping"))?;

    let tree = Tree::read(text).ok_or_else(|| {
        refuse("the parser and the text disagree on where the target's values are")
    })?;
    let edited = |edits| edited(text, edits, target_map, result_map);
    match tree.root() {
        Some(root) if !tree.node(root).is_empty_scalar() && target_map.is_empty() => {
            let filled = fill_empty_root(&tree, tree.node(root), result_map);
            edited(filled.into_iter().collect())
        }
        Some(root) if !tree.node(root).is_empty_scalar() => {
            let settle = |lists| Plan::settle(&tree, root, target_map, result_map, pairing, lists);
            let plan = settle(Lists::InPlace)?;
            let out = edited(plan.edits);
            let reads_back = |out: &Result<String, Error>| {
                out.as_ref()
                    .is_ok_and(|out| YamlCodec::reads_back(out, result, Written::InPlace).is_ok())
            };
            if plan.edited_lists.is_empty() || reads_back(&out) {
                return out;
            }
            // A list edited in place can go wrong where one written again does
            // not, as when an element moves past another that reuses the name of
            // its anchor. An inner list is tried before the one it is in.
            const TRIED: usize = 16;
            for &list in plan.edited_lists.iter().take(TRIED) {
                let out = settle(Lists::InPlaceBut(list)).and_then(|plan| edited(plan.edits));
                if reads_back(&out) {
                    return out;
                }
            }
            edited(settle(Lists::WrittenAgain)?.edits)
        }
        _ => edited(append_to_empty(text, result_map).into_iter().collect()),
    }
}

/// `text` with `edits` made, in its own line endings, or with an explicit `{}`
/// where they leave nothing of `target`.
fn edited(
    text: &str,
    mut edits: Vec<Edit>,
    target: &IndexMap<String, Node<YamlLeaf>>,
    result: &IndexMap<String, Node<YamlLeaf>>,
) -> Result<String, Error> {
    let newline = if mostly_crlf(text) { "\r\n" } else { "\n" };
    if newline == "\r\n" {
        for edit in &mut edits {
            // Text moved within the file has its line endings already.
            edit.text = edit.text.replace("\r\n", "\n").replace('\n', "\r\n");
        }
    }

    let mut out = splice(text, edits).ok_or_else(|| refuse("two of its edits would overlap"))?;
    if result.is_empty() && !target.is_empty() && holds_no_node(&out) {
        out = with_empty_mapping(&out, newline);
    }
    Ok(out)
}

/// The edits that turn a target into its result.
struct Plan {
    edits: Vec<Edit>,
    /// The lists that keep the text of their unchanged elements, inner ones first.
    edited_lists: Vec<NodeId>,
}

impl Plan {
    /// Walks the mapping `root` for its edits, and again as long as a walk finds
    /// aliases its edits would leave without their anchor, or with another value
    /// there: in a list those are then written as their value. Doing so can drop
    /// further anchors, so a chain of them takes a walk each, and past a few every
    /// changed list is written again instead.
    fn settle(
        tree: &Tree,
        root: NodeId,
        target: &IndexMap<String, Node<YamlLeaf>>,
        result: &IndexMap<String, Node<YamlLeaf>>,
        pairing: &Pairing,
        lists: Lists,
    ) -> Result<Self, Error> {
        const WALKS: usize = 8;
        let anchors = Anchors::of(tree);
        let mut lost = BTreeSet::new();
        let mut walks = 1;
        loop {
            let mut editor = Editor {
                tree,
                lists: if walks < WALKS {
                    lists
                } else {
                    Lists::WrittenAgain
                },
                anchors: &anchors,
                lost: &lost,
                losing: BTreeSet::new(),
                pairing: Some(pairing),
                edits: Vec::new(),
                edited_lists: Vec::new(),
                path: DiagnosticPath::new(),
                final_line_break: false,
            };
            editor.mapping(root, target, result, None)?;
            if walks == WALKS || editor.losing.is_subset(&lost) {
                return Ok(Plan {
                    edits: editor.edits,
                    edited_lists: editor.edited_lists,
                });
            }
            let mut losing = editor.losing;
            lost.append(&mut losing);
            walks += 1;
        }
    }
}

/// Whether a changed list keeps the text of its unchanged elements.
#[derive(Clone, Copy, PartialEq)]
enum Lists {
    InPlace,
    /// All but one.
    InPlaceBut(NodeId),
    WrittenAgain,
}

/// The aliases of a text and the nodes they stand for, each where it starts.
struct Anchors {
    /// Each alias and the node it names, in order.
    aliases: Vec<(usize, NodeId)>,
    /// Each node some alias names, at its anchor, in order.
    named: Vec<(usize, NodeId)>,
    /// The aliases to each of those.
    aliases_to: HashMap<NodeId, Vec<usize>>,
}

impl Anchors {
    fn of(tree: &Tree) -> Self {
        let aliases: Vec<_> = tree.aliases().collect();
        let mut aliases_to: HashMap<NodeId, Vec<usize>> = HashMap::new();
        for &(at, target) in &aliases {
            aliases_to.entry(target).or_default().push(at);
        }
        let mut named: Vec<_> = aliases_to
            .keys()
            .map(|&id| (tree.node(id).outer, id))
            .collect();
        named.sort_unstable();
        Anchors {
            aliases,
            named,
            aliases_to,
        }
    }

    fn aliases_in(&self, range: &Range<usize>) -> &[(usize, NodeId)] {
        placed_in(&self.aliases, range)
    }

    fn named_in(&self, range: &Range<usize>) -> &[(usize, NodeId)] {
        placed_in(&self.named, range)
    }

    fn aliases_to(&self, id: NodeId) -> &[usize] {
        self.aliases_to.get(&id).map_or(&[], Vec::as_slice)
    }
}

/// The part of `places`, which are in order, that lies in `range`.
fn placed_in<'a>(places: &'a [(usize, NodeId)], range: &Range<usize>) -> &'a [(usize, NodeId)] {
    let first = places.partition_point(|&(at, _)| at < range.start);
    let end = places.partition_point(|&(at, _)| at < range.end);
    &places[first..end.max(first)]
}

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

/// Whether `text` holds no node, or a single one with no text: what is left
/// of a mapping once a prune removes every key is then only whitespace,
/// comments, directives and document markers. Most YAML loaders read such a
/// file as null, not as an empty mapping, so the prune writes an explicit `{}`.
fn holds_no_node(text: &str) -> bool {
    Tree::read(text).is_some_and(|tree| {
        tree.root()
            .is_none_or(|root| tree.node(root).is_empty_scalar())
    })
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
    let offsets = ByteOffsets::new(out);
    let mut line_start = 0;
    while line_start < out.len() {
        let line_end = offsets.line_end(line_start);
        let line = out[line_start..line_end].trim_start_matches(BYTE_ORDER_MARK);
        let after_marker = line.strip_prefix("...");
        if after_marker.is_some_and(|rest| rest.trim().is_empty() || rest.starts_with([' ', '\t']))
        {
            return format!(
                "{}{empty_mapping}{}",
                &out[..line_start],
                &out[line_start..]
            );
        }
        line_start = line_end;
    }
    let separator = if out.ends_with(['\r', '\n', BYTE_ORDER_MARK]) {
        ""
    } else {
        newline
    };
    format!("{out}{separator}{empty_mapping}")
}

/// A byte-range replacement in the original text.
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

/// `text` with every edit made, or `None` when an edit ends before it starts or
/// past the text, or two edits overlap. Insertions at one offset keep the order they were pushed
/// in, so a nested mapping's addition, pushed before its parent's, lands above
/// it; `sort_by_key` is stable.
fn splice(text: &str, mut edits: Vec<Edit>) -> Option<String> {
    edits.sort_by_key(|e| (e.start, e.end));
    if edits.iter().any(|e| e.start > e.end || e.end > text.len())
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
    let mut insert = if text.ends_with(['\n', BYTE_ORDER_MARK]) {
        String::new()
    } else {
        String::from("\n")
    };
    for (key, value) in rmap {
        insert.push_str(&emit_entry(key, None, value, None));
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
/// `rmap` is empty. [`Editor::mapping`] cannot add to it, having no entry to add
/// after. The entries start at column 0; after a `---`, anchor or tag on the
/// same line they start on the next one, so the marker stays on the mapping
/// rather than its first key. The mapping's comments go above them, those indented
/// below it too, which would otherwise be the last entry's.
fn fill_empty_root(
    tree: &Tree,
    root: &Placed,
    rmap: &IndexMap<String, Node<YamlLeaf>>,
) -> Option<Edit> {
    if rmap.is_empty() {
        return None;
    }
    let entries: Vec<String> = rmap
        .iter()
        .map(|(key, value)| emit_entry(key, None, value, None))
        .collect();
    let line_start = tree.offsets.line_start(root.start);
    let marker = tree.src[line_start..root.start].trim_end_matches([' ', '\t']);
    let line_end = tree.offsets.line_end(root.end);
    let mut kept = KeptComments::default();
    kept.add(tree, root.start, root.end);
    kept.add(tree, root.end, line_end);
    let end = past_indented_comments(tree, line_start, line_end);
    kept.add_lines(tree, line_end, end);
    let beside = if marker.is_empty() {
        kept.beside.trim_start()
    } else {
        kept.beside.as_str()
    };
    let lead = if marker.is_empty() && beside.is_empty() {
        String::new()
    } else {
        format!("{beside}\n")
    };
    Some(Edit {
        start: line_start + marker.len(),
        end,
        text: format!("{lead}{}{}\n", kept.below, entries.join("\n")),
    })
}

/// One entry of a mapping being edited, or one element of a sequence.
struct Child {
    /// Where its text starts: at its `-` or an explicit key's `?`, or else at any
    /// anchor or tag before the key or the element.
    start: usize,
    /// Just past an entry's `:`, when it has one.
    lead: Option<usize>,
    value: NodeId,
    /// Just past its last content.
    content_end: usize,
    /// Where its lines end: past the line of its last content, including a
    /// block scalar's trailing blank lines.
    end: usize,
    /// `end`, plus, in a block collection, the comments below that are its own (see
    /// [`past_indented_comments`]) and the blank lines [`Tree::past_kept_lines`]
    /// adds.
    end_with_comments: usize,
}

impl Child {
    /// Where its own text is, without the rest of its last line.
    fn range(&self) -> Range<usize> {
        self.start..self.content_end
    }
}

/// The key of a [`Child`].
struct Key {
    /// The key as the reader names it.
    name: String,
    /// What the key is: a string, or a number or bool named as one.
    kind: KeyKind,
    node: NodeId,
}

/// The entries of a mapping in the target, key and child in step.
struct Entries {
    keys: Vec<Key>,
    children: Vec<Child>,
    by_name: HashMap<String, usize>,
}

impl Entries {
    fn find(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }
}

/// `end`, moved past the comments that follow it, after blank lines or not, and are
/// indented deeper than the entry that starts at `start`: those belong to it.
fn past_indented_comments(tree: &Tree, start: usize, end: usize) -> usize {
    let indent = column(tree, start);
    let mut end = end;
    loop {
        let rest = tree.src[end..].trim_start_matches([' ', '\t', '\r', '\n']);
        let at = tree.src.len() - rest.len();
        if !rest.starts_with('#') || column(tree, at) <= indent {
            return end;
        }
        end = tree.offsets.line_end(at);
    }
}

/// `line` up to its comment and the white space before that, and the two of them,
/// without its line break.
fn split_comment(line: &str) -> (&str, &str) {
    let is_blank = [' ', '\t'];
    let starts_a_comment = |&(at, _): &(usize, &str)| at == 0 || line[..at].ends_with(is_blank);
    let Some((at, _)) = line.match_indices('#').find(starts_a_comment) else {
        return (line, "");
    };
    let text = line[..at].trim_end_matches(is_blank);
    (text, line[text.len()..].trim_end())
}

/// The comments that stay with an entry or element whose value is written again.
#[derive(Default)]
struct KeptComments {
    /// Those on its own lines, each with the white space before it.
    beside: String,
    /// Those on lines of their own below it, as whole lines.
    below: String,
}

impl KeptComments {
    fn is_empty(&self) -> bool {
        self.beside.is_empty() && self.below.is_empty()
    }

    /// Adds the comments between `from`, which is on a line of the entry, and `to`.
    fn add(&mut self, tree: &Tree, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            let end = tree.offsets.line_end(at).min(to);
            let (text, comment) = split_comment(&tree.src[at..end]);
            if at == from || !text.is_empty() {
                self.beside.push_str(comment);
            } else {
                self.add_lines(tree, at, end);
            }
            at = end;
        }
    }

    /// Adds the comments on lines of their own from `from`, the start of a line, to
    /// `to`.
    fn add_lines(&mut self, tree: &Tree, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            let end = tree.offsets.line_end(at).min(to);
            let line = &tree.src[at..end];
            if line.trim_start().starts_with('#') {
                self.below.push_str(line.trim_end());
                self.below.push('\n');
            }
            at = end;
        }
    }

    /// `text`, an entry or element written at the column `indent`, with the comments.
    /// Those of an element that is a collection go on its `-`'s line, with the
    /// collection below, since beside its first child they would be that child's.
    fn written_into(&self, text: &str, indent: usize, is_collection_element: bool) -> String {
        if self.is_empty() {
            return text.to_string();
        }
        let Self { beside, below } = self;
        if is_collection_element {
            let children = &text["-".len()..];
            return format!("-{beside}\n{below}{} {children}", " ".repeat(indent));
        }
        let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
        let written = format!("{first}{beside}\n{below}{rest}");
        written.trim_end_matches('\n').to_string()
    }
}

/// How far into its line `at` is.
fn column(tree: &Tree, at: usize) -> usize {
    at - tree.offsets.line_start(at)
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

/// Where a new value goes in place of an old one: the byte range it replaces,
/// with the text that has to come before and after it there.
struct ValueSlot<'a> {
    start: usize,
    end: usize,
    before: String,
    after: &'a str,
}

impl<'a> ValueSlot<'a> {
    /// The slot of `child`'s value, for a new scalar or one written in flow
    /// form. It is the value's own text, from any tag before it, which would
    /// retype the new value (`k: !!str 5`); an anchor before the tag stays. The
    /// slot keeps a comment on the value's line, so it differs for these:
    ///
    /// - A tag on an earlier line than a scalar stays, with the comment that
    ///   may follow it. One before a flow collection goes, comment and all.
    /// - A value with no text of its own (`k:`, `k: # c`, `k: &a`, `k: !!str`,
    ///   and `k: |` with only blank lines below it) is written after the `:`,
    ///   over any anchor, tag or header there, unless a comment stands before the
    ///   header: only that and the tag go then. With no `:` either, an explicit
    ///   `? k` gets a `: value` line of its own below the key, and a key in a
    ///   flow mapping (`{k, ...}`) gets `: value` right after it.
    /// - A block scalar's slot runs from its header to the end of its last line
    ///   of content, and keeps whatever follows the header on its line.
    fn of(tree: &Tree<'a>, child: &Child, in_flow: bool) -> Self {
        let src = tree.src;
        let value = tree.node(child.value);
        let on_one_line = |from: usize, to: usize| !src[from..to].contains(['\r', '\n']);
        let without_text = |end: usize| match child.lead {
            None if in_flow => ValueSlot {
                start: child.content_end,
                end: child.content_end,
                before: ": ".to_string(),
                after: "",
            },
            None => Self::on_a_line_below(tree, child),
            Some(lead) if on_one_line(lead, value.outer) => ValueSlot {
                start: lead,
                end,
                before: " ".to_string(),
                after: "",
            },
            Some(_) => ValueSlot {
                start: value.outer,
                end,
                before: String::new(),
                after: "",
            },
        };
        let tag = value.tag.as_ref().map(|tag| tag.start);
        let from_the_tag = |keep_above: bool| match tag {
            Some(tag) if !keep_above || on_one_line(tag, value.start) => tag,
            _ => value.start,
        };
        match &value.content {
            Content::Empty => without_text(value.end),
            Content::Scalar {
                block: Some(block), ..
            } => {
                let content = src[block.lines.clone()].trim_end_matches([' ', '\t', '\r', '\n']);
                if content.is_empty() {
                    let mut above = KeptComments::default();
                    above.add(tree, child.lead.unwrap_or(child.start), value.start);
                    if above.is_empty() {
                        return without_text(block.header_end);
                    }
                    let (start, below_the_tag) = Self::start_without_the_tag(src, value);
                    return ValueSlot {
                        start,
                        end: block.header_end,
                        before: below_the_tag.to_string(),
                        after: "",
                    };
                }
                let after_header = &src[block.header_end..];
                let line_end = after_header.find(['\r', '\n']).unwrap_or(0);
                ValueSlot {
                    start: from_the_tag(true),
                    end: block.lines.start + content.len(),
                    before: String::new(),
                    after: &after_header[..line_end],
                }
            }
            _ => ValueSlot {
                start: from_the_tag(!value.is_flow_collection()),
                end: value.end,
                before: String::new(),
                after: "",
            },
        }
    }

    /// Where `value` starts with any tag before it, and what stands between the two
    /// and stays: a comment, an anchor.
    fn start_without_the_tag(src: &'a str, value: &Placed) -> (usize, &'a str) {
        let Some(tag) = &value.tag else {
            return (value.start, "");
        };
        let between = src[tag.end..value.start].trim_start_matches([' ', '\t']);
        if between.trim().is_empty() {
            return (tag.start, "");
        }
        let Some(below) = between
            .strip_prefix("\r\n")
            .or_else(|| between.strip_prefix(['\r', '\n']))
        else {
            return (tag.start, between);
        };
        let before = src[..tag.start].trim_end_matches([' ', '\t']);
        let is_alone_on_its_line = before.ends_with(['\r', '\n']);
        (
            before.len(),
            if is_alone_on_its_line { below } else { between },
        )
    }

    /// The slot for the value of an explicit `? key` written with no `:`: a
    /// line of its own after the key's line, at the `?`'s column.
    fn on_a_line_below(tree: &Tree, child: &Child) -> Self {
        let at = tree.offsets.line_end(child.content_end);
        let indent = " ".repeat(column(tree, child.start));
        let (before, after) = if tree.src[..at].ends_with('\n') {
            (format!("{indent}: "), "\n")
        } else {
            (format!("\n{indent}: "), "")
        };
        ValueSlot {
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

/// Walks the target and the result together and gathers the edits that turn one
/// into the other.
struct Editor<'t> {
    tree: &'t Tree<'t>,
    lists: Lists,
    anchors: &'t Anchors,
    /// Where each alias is that an earlier walk found to lose its anchor, or the
    /// value it has there, by the edits.
    lost: &'t BTreeSet<usize>,
    /// The same, as this walk finds them.
    losing: BTreeSet<usize>,
    /// The merge's pairing of what is being edited, when it paired any record there
    /// or below.
    pairing: Option<&'t Pairing>,
    edits: Vec<Edit>,
    edited_lists: Vec<NodeId>,
    /// The key path of the collection being edited.
    path: DiagnosticPath,
    /// Whether an addition already puts a line break at the end of a text
    /// that has none there.
    final_line_break: bool,
}

impl<'t> Editor<'t> {
    fn insert(&mut self, at: usize, text: String) {
        self.replace(at..at, text);
    }

    fn replace(&mut self, range: Range<usize>, text: String) {
        self.edits.push(Edit {
            start: range.start,
            end: range.end,
            text,
        });
    }

    fn refuse(&self, why: &'static str) -> Error {
        Error::UnsafeEdit {
            kind: YamlCodec::KIND,
            refusal: Refusal::because(why).at(self.path.clone()),
        }
    }

    /// Notes that no anchor in `range` is there for an alias any more.
    fn drop_anchors(&mut self, range: Range<usize>) {
        for &(_, id) in self.anchors.named_in(&range) {
            self.losing.extend(self.anchors.aliases_to(id));
        }
    }

    fn has_lost_alias(&self, range: Range<usize>) -> bool {
        self.lost.range(range).next().is_some()
    }

    /// A child of the collection `parent`.
    fn child(&self, parent: &Placed, start: usize, lead: Option<usize>, id: NodeId) -> Child {
        let tree = self.tree;
        let value = tree.node(id);
        let end = tree.line_after(value.end);
        let end_with_comments = if parent.is_block_collection() {
            past_indented_comments(tree, start, end)
        } else {
            end
        };
        Child {
            start,
            lead,
            value: id,
            content_end: value.end,
            end,
            end_with_comments: tree.past_kept_lines(end_with_comments),
        }
    }

    /// The entries of the mapping `id`, or `None` when it is not one or a key
    /// is not a scalar the reader names.
    fn entries(&self, id: NodeId) -> Option<Entries> {
        let tree = self.tree;
        let node = tree.node(id);
        let Content::Mapping { entries, .. } = &node.content else {
            return None;
        };
        let mut out = Entries {
            keys: Vec::with_capacity(entries.len()),
            children: Vec::with_capacity(entries.len()),
            by_name: HashMap::with_capacity(entries.len()),
        };
        for entry in entries {
            let (name, kind) = key_of(tree, entry.key)?;
            out.by_name.insert(name.clone(), out.keys.len());
            out.keys.push(Key {
                name,
                kind,
                node: entry.key,
            });
            out.children
                .push(self.child(node, entry.start, entry.colon_end, entry.value));
        }
        Some(out)
    }

    /// Edits the mapping `id` from `tmap` to `rmap`, both non-empty: drops,
    /// changes and adds its entries. Goes into mappings non-empty on both sides.
    /// `list` is what the target writes here in the elements of the list the
    /// mapping is in, if it is in one.
    fn mapping(
        &mut self,
        id: NodeId,
        tmap: &IndexMap<String, Node<YamlLeaf>>,
        rmap: &IndexMap<String, Node<YamlLeaf>>,
        list: Option<&KeySpellings>,
    ) -> Result<(), Error> {
        let tree = self.tree;
        let entries = self
            .entries(id)
            .ok_or_else(|| self.refuse("a key of the mapping is not a scalar"))?;
        let style = (!tree.node(id).is_block_collection()).then(|| FlowStyle::of(tree, &entries));
        for (name, value) in rmap {
            let Some(old) = tmap.get(name) else { continue };
            let is_kept = old == value && (list.is_none() || self.lost.is_empty());
            if is_kept {
                continue;
            }
            self.path.push(Step::Key(name.clone()));
            let outer = self.pairing;
            self.pairing = outer.and_then(|pairing| pairing.key(name));
            let at = entries
                .find(name)
                .ok_or_else(|| self.refuse("the key has no entry in the target's text"))?;
            let place = Place {
                child: &entries.children[at],
                key: Some(&entries.keys[at]),
                style,
                list: list.and_then(|keys| keys.under(name)),
            };
            self.value(&place, old, value)?;
            self.path.pop();
            self.pairing = outer;
        }

        let removed: Vec<bool> = entries
            .keys
            .iter()
            .map(|key| !rmap.contains_key(&key.name))
            .collect();
        for (child, _) in entries
            .children
            .iter()
            .zip(&removed)
            .filter(|(_, &gone)| gone)
        {
            self.drop_anchors(child.range());
        }
        let added: Vec<(&String, &Node<YamlLeaf>)> = rmap
            .iter()
            .filter(|(name, _)| !tmap.contains_key(*name))
            .collect();
        let mut siblings = KeySpellings::default();
        if !added.is_empty() && list.is_none() {
            for key in &entries.keys {
                siblings.add_key(tree, key.name.clone(), key.kind, key.node);
            }
        }
        let siblings = list.unwrap_or(&siblings);
        let mut inserts = Vec::with_capacity(added.len());
        for (name, value) in &added {
            if siblings.cannot_spell_entry(name, value) {
                self.path.push(Step::Key((*name).clone()));
                return Err(self.refuse(KEY_OF_UNKNOWN_TYPE));
            }
            let spelled = siblings.spell(name);
            let origin = Origin::new(tree, siblings.under(name), None);
            inserts.push(Insert {
                after: entries.children.len(),
                text: Inserted::Written(match &style {
                    Some(style) => style.entry(name, spelled, value, &origin),
                    None => emit_entry(name, spelled, value, Some(&origin)),
                }),
            });
        }
        self.children(id, &entries.children, &removed, &inserts, style)
            .map_err(|why| refuse_at(why, &self.path, added[0].0))
    }

    /// Edits the sequence `id` from `old` to `new`, both non-empty. An element
    /// that is in both stays as it is, and a record the reconcile merged by its key
    /// is edited in place; one the result orders otherwise moves, as its own text;
    /// one it drops goes, and a new one is written after the element before it.
    /// `keys` is what the target writes in the sequence's elements, and `outer` how
    /// the flow collection the sequence is in is written, if it is in one.
    ///
    /// An alias to a node this edit changes or drops, or that would come before
    /// its anchor, is written as its value.
    fn sequence(
        &mut self,
        id: NodeId,
        old: &[Node<YamlLeaf>],
        new: &[Node<YamlLeaf>],
        keys: &KeySpellings,
        outer: Option<FlowStyle<'t>>,
    ) -> Result<(), Error> {
        let tree = self.tree;
        let node = tree.node(id);
        let Content::Sequence { items, .. } = &node.content else {
            return Err(self.refuse("the value is not a sequence"));
        };
        let children: Vec<Child> = items
            .iter()
            .map(|item| self.child(node, item.start, None, item.node))
            .collect();
        if children.len() != old.len() {
            return Err(self.refuse("the sequence is not the one the target was read with"));
        }
        let style = node
            .is_flow_collection()
            .then(|| FlowStyle::of_value(self, id, outer));
        let pairing = self.pairing;
        let origins = origins(pairing, old, new);
        let below = |at: usize| pairing.and_then(|pairing| pairing.below(at));
        let stays = longest_run(&origins);
        let mut becomes = vec![None; children.len()];
        for (at, origin) in origins.iter().enumerate() {
            if let Some(origin) = origin {
                becomes[*origin] = Some(at);
            }
        }
        let place = |origin: usize| Place {
            child: &children[origin],
            key: None,
            style,
            list: Some(keys),
        };

        let mut removed = vec![true; children.len()];
        for (at, origin) in origins.iter().enumerate() {
            let Some(origin) = origin.filter(|_| stays[at]) else {
                continue;
            };
            removed[origin] = false;
            self.path.push(Step::Index(origin));
            self.pairing = below(at);
            self.value(&place(origin), &old[origin], &new[at])?;
            self.path.pop();
        }
        for (child, _) in children.iter().zip(&becomes).filter(|(_, to)| to.is_none()) {
            self.drop_anchors(child.range());
        }
        let mut inserts = Vec::new();
        let mut after = 0;
        let is_unterminated = |child: &Child| {
            child.end == tree.src.len() && ends_without_a_line_break_in_a_block_scalar(tree)
        };
        for (at, origin) in origins.iter().enumerate() {
            if let Some(origin) = origin.filter(|_| stays[at]) {
                after = origin + 1;
                continue;
            }
            let text = match *origin {
                Some(origin) if style.is_some() || !is_unterminated(&children[origin]) => {
                    self.move_anchors(&children, &becomes, origin);
                    self.path.push(Step::Index(origin));
                    self.pairing = below(at);
                    let text = self.moved(&place(origin), &old[origin], &new[at])?;
                    self.path.pop();
                    let comment =
                        style.map_or("", |_| flow_gap(tree, node, &children, origin + 1).comment);
                    let comment = comment.to_string();
                    Inserted::Moved { text, comment }
                }
                origin => {
                    if keys.cannot_spell(&new[at]) {
                        return Err(self.refuse(KEY_OF_UNKNOWN_TYPE));
                    }
                    if let Some(origin) = origin {
                        self.drop_anchors(children[origin].range());
                    }
                    let from = origin.map(|origin| Source {
                        node: children[origin].value,
                        held: &old[origin],
                        pairing: below(at),
                    });
                    let origin = Origin::new(tree, Some(keys), from);
                    Inserted::Written(match &style {
                        Some(style) => style.value(&new[at], &origin),
                        None => YamlCodec::emit_item(&new[at], &origin),
                    })
                }
            };
            inserts.push(Insert { after, text });
        }
        self.children(id, &children, &removed, &inserts, style)
            .map_err(|why| self.refuse(why))
    }

    /// Notes the aliases that come before their anchor once the element `origin` of
    /// `children` moves to where it `becomes` an element of the result: those in it
    /// to an anchor in an element it moves before, and those to an anchor in it in
    /// elements it moves past.
    fn move_anchors(&mut self, children: &[Child], becomes: &[Option<usize>], origin: usize) {
        let range = children[origin].range();
        let element_at = |at: usize| {
            let last = children.partition_point(|child| child.start <= at);
            last.checked_sub(1)
                .filter(|&child| at < children[child].content_end)
        };
        let place = becomes[origin];
        for &(at, target) in self.anchors.aliases_in(&range) {
            let anchor = element_at(self.tree.node(target).outer);
            if anchor.is_some_and(|anchor| becomes[anchor] > place) {
                self.losing.insert(at);
            }
        }
        for &(_, id) in self.anchors.named_in(&range) {
            let passed = self
                .anchors
                .aliases_to(id)
                .iter()
                .filter(|&&at| element_at(at).is_some_and(|alias| becomes[alias] < place));
            self.losing.extend(passed);
        }
    }

    /// The element at `place` with the edits that turn it from `old` to `new`, for
    /// writing elsewhere in its list.
    fn moved(
        &mut self,
        place: &Place<'_, 't>,
        old: &Node<YamlLeaf>,
        new: &Node<YamlLeaf>,
    ) -> Result<String, Error> {
        let tree = self.tree;
        let outside = mem::take(&mut self.edits);
        let done = self.value(place, old, new);
        let mut edits = mem::replace(&mut self.edits, outside);
        done?;
        let child = place.child;
        let end = match place.style {
            None => child.end_with_comments,
            Some(_) => child.content_end,
        };
        for edit in &mut edits {
            edit.start = edit.start.saturating_sub(child.start);
            edit.end = edit.end.saturating_sub(child.start);
        }
        let mut text = splice(&tree.src[child.start..end], edits)
            .ok_or_else(|| self.refuse("two edits of an element that moves would overlap"))?;
        if place.style.is_none() && !text.ends_with('\n') {
            text.push('\n');
        }
        Ok(text)
    }

    /// Edits the value at `place` from `old` to `new`. A block mapping the result
    /// empties, or an empty `{}` it fills, is re-rendered whole: deleting its last
    /// entry would leave `key:`, which reads as null, and an empty `{}` has no
    /// entry to add after.
    ///
    /// In a flow collection, where a block entry would not parse, any other
    /// changed value is written in flow form in place of the old one. So is a
    /// value that was a flow collection in a block one, which keeps an anchor
    /// before it and a comment after it, unless it was an empty `{}` or `[]` the
    /// result fills: that is re-rendered as a block, since `{}` is how an emptied
    /// block mapping is written. What is re-rendered keeps its own comments (see
    /// [`Editor::kept_comments`]).
    ///
    /// A value in a list may be equal: it is then left alone, but for an alias in
    /// it whose anchor is lost.
    fn value(
        &mut self,
        place: &Place<'_, 't>,
        old: &Node<YamlLeaf>,
        new: &Node<YamlLeaf>,
    ) -> Result<(), Error> {
        let tree = self.tree;
        let child = place.child;
        let value = tree.node(child.value);
        if old == new && !self.has_lost_alias(child.range()) {
            return Ok(());
        }
        // An entry keeps its key as it is written, so one that is an alias left
        // without its anchor takes writing the list again.
        let key = place.list.and(place.key).map(|key| tree.node(key.node));
        if key.is_some_and(|key| self.has_lost_alias(key.start..key.end)) {
            return Err(self.refuse("the key is an alias whose anchor goes"));
        }
        if old != new {
            self.losing.extend(self.anchors.aliases_to(child.value));
        }
        let is_alias = matches!(value.content, Content::Alias(_));
        if let (Node::Map(old), Node::Map(new)) = (old, new) {
            if !old.is_empty() && !new.is_empty() {
                if is_alias && place.list.is_none() {
                    return Err(self.refuse(
                        "the value is an alias to a mapping, which cannot be edited inside",
                    ));
                }
                if !is_alias && value.layout() != Some(Layout::Pair) {
                    return self.mapping(child.value, old, new, place.list);
                }
            }
        }
        let own_keys;
        let keys = match place.list {
            Some(keys) => keys,
            None => {
                own_keys = KeySpellings::of(tree, child.value);
                &own_keys
            }
        };
        if let (Node::Array(old), Node::Array(new)) = (old, new) {
            let is_edited = !old.is_empty()
                && !new.is_empty()
                && !is_alias
                && match self.lists {
                    Lists::InPlace => true,
                    Lists::InPlaceBut(list) => list != child.value,
                    Lists::WrittenAgain => false,
                };
            let items = keys.items().filter(|_| is_edited);
            if items
                .is_some_and(|items| self.try_sequence(child.value, old, new, items, place.style))
            {
                return Ok(());
            }
        }
        if keys.cannot_spell(new) {
            return Err(self.refuse(KEY_OF_UNKNOWN_TYPE));
        }
        let from = Source {
            node: child.value,
            held: old,
            pairing: self.pairing,
        };
        let origin = Origin::new(tree, Some(keys), Some(from));
        let is_filled = fills_an_empty_collection(old, new);
        let stays_flow = value.is_flow_collection() && !is_filled;
        let style = place
            .style
            .or_else(|| stays_flow.then(|| FlowStyle::of_value(self, child.value, None)));
        let slot = ValueSlot::of(tree, child, place.style.is_some());
        if let Some(style) = style {
            let is_same_kind = matches!(
                (old, new),
                (Node::Map(_), Node::Map(_)) | (Node::Array(_), Node::Array(_))
            );
            let is_emptied = is_same_kind && fills_an_empty_collection(new, old);
            if is_emptied && !is_alias && self.empty_flow_with_comments(child.value, &style) {
                return Ok(());
            }
            self.drop_anchors(value.start..value.end);
            self.edits.push(slot.holding(&style.value(new, &origin)));
            return Ok(());
        }
        if matches!((old, new), (Node::Leaf(_), Node::Leaf(_))) {
            let text = YamlCodec::emit_from(new, Some(&origin));
            self.edits.push(slot.holding(text.trim_end_matches('\n')));
            return Ok(());
        }
        self.drop_anchors(child.range());
        let text = match place.key {
            Some(key) => {
                let entry = emit_entry(&key.name, None, new, Some(&origin));
                with_the_key_as_written(tree, key, entry).map_err(|why| self.refuse(why))?
            }
            None => YamlCodec::emit_item(new, &origin),
        };
        // A tab before the child is not indentation, and goes with it.
        let line_start = tree.offsets.line_start(child.start);
        let (start, indent) = if starts_its_line(tree, child.start) {
            let line = &tree.src[line_start..child.start];
            let indent = line.len() - line.trim_start_matches(' ').len();
            (line_start + indent, indent)
        } else {
            (child.start, column(tree, child.start))
        };
        let is_collection = match new {
            Node::Map(map) => !map.is_empty(),
            Node::Array(items) => !items.is_empty(),
            Node::Leaf(_) => false,
        };
        let children = if value.is_block_collection() {
            self.children_of(child.value)
        } else {
            Vec::new()
        };
        let mut kept = self.kept_comments(place, &children, is_filled);
        // Comments indented under a last child go with it.
        let mut end = children
            .last()
            .map_or(child.end, |last| last.end_with_comments);
        if is_collection {
            // Below a new last child they could be indented under that.
            kept.add_lines(tree, end, child.end_with_comments);
            end = child.end_with_comments;
        }
        let text = kept.written_into(
            indent_lines(&text, indent).trim_start(),
            indent,
            is_collection && place.key.is_none(),
        );
        self.replace(start..end, format!("{text}\n"));
        Ok(())
    }

    /// The children of the collection `id`, or none when it is not one.
    fn children_of(&self, id: NodeId) -> Vec<Child> {
        let node = self.tree.node(id);
        match &node.content {
            Content::Mapping { entries, .. } => entries
                .iter()
                .map(|entry| self.child(node, entry.start, entry.colon_end, entry.value))
                .collect(),
            Content::Sequence { items, .. } => items
                .iter()
                .map(|item| self.child(node, item.start, None, item.node))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The comments of the entry or element at `place` that stay when it is written
    /// again: those before the last of `children`, a block collection's, that are not a
    /// child's, or, for any other value, those before it, after it and in an empty `{}`
    /// or `[]` the result fills.
    fn kept_comments(&self, place: &Place, children: &[Child], is_filled: bool) -> KeptComments {
        let tree = self.tree;
        let child = place.child;
        let value = tree.node(child.value);
        let from = match place.key {
            Some(key) => tree.node(key.node).end,
            None => child.start,
        };
        let mut kept = KeptComments::default();
        kept.add(tree, from, value.start);
        if is_filled {
            kept.add(tree, value.start, value.end);
        }
        if value.is_block_collection() {
            for pair in children.windows(2) {
                kept.add_lines(tree, pair[0].end_with_comments, pair[1].start);
            }
        } else {
            let end = match &value.content {
                Content::Scalar {
                    block: Some(block), ..
                } => block.header_end,
                _ => value.end,
            };
            kept.add(tree, end, tree.offsets.line_end(end));
        }
        kept
    }

    /// Takes everything but its comments out of the flow collection `id`, or does
    /// nothing and returns false when none of them would stay.
    fn empty_flow_with_comments(&mut self, id: NodeId, style: &FlowStyle) -> bool {
        let node = self.tree.node(id);
        let children = self.children_of(id);
        let holds_a_comment = (0..=children.len()).any(|at| {
            let gap = flow_gap(self.tree, node, &children, at);
            gap.lines.contains('#') || (at == 0 && !gap.comment.is_empty())
        });
        if holds_a_comment {
            self.drop_anchors(node.start..node.end);
            self.change_flow(id, &children, &vec![true; children.len()], &[], style);
        }
        holds_a_comment
    }

    /// [`Editor::sequence`], or false, with nothing done, when it cannot edit the
    /// sequence, which then has to be written again.
    fn try_sequence(
        &mut self,
        id: NodeId,
        old: &[Node<YamlLeaf>],
        new: &[Node<YamlLeaf>],
        keys: &KeySpellings,
        outer: Option<FlowStyle<'t>>,
    ) -> bool {
        let edits = self.edits.len();
        let (path, pairing) = (self.path.clone(), self.pairing);
        let final_line_break = self.final_line_break;
        let done = self.sequence(id, old, new, keys, outer).is_ok();
        self.pairing = pairing;
        if done {
            self.edited_lists.push(id);
            return true;
        }
        self.edits.truncate(edits);
        self.path = path;
        self.final_line_break = final_line_break;
        false
    }

    /// Drops the `removed` children of the collection `id` and writes the
    /// `inserts`, which are in order.
    fn children(
        &mut self,
        id: NodeId,
        children: &[Child],
        removed: &[bool],
        inserts: &[Insert],
        style: Option<FlowStyle>,
    ) -> Result<(), &'static str> {
        match style {
            Some(style) => {
                self.change_flow(id, children, removed, inserts, &style);
                Ok(())
            }
            None => self.change_block(id, children, removed, inserts),
        }
    }

    /// Drops the `removed` children of the block collection `id`, each with its
    /// lines, and writes each of `inserts` on lines of its own after the child it
    /// follows, or after the line the collection's own key or `-` is on. When the
    /// first child shares its line with what holds the collection (`: a: 1`,
    /// `- - a`), what comes first instead is written there, but for a comment.
    fn change_block(
        &mut self,
        id: NodeId,
        children: &[Child],
        removed: &[bool],
        inserts: &[Insert],
    ) -> Result<(), &'static str> {
        let tree = self.tree;
        let first = &children[0];
        let indent = column(tree, first.start);
        let lines = |inserts: &[Insert]| -> String {
            inserts
                .iter()
                .map(|insert| match &insert.text {
                    Inserted::Written(text) => format!("{}\n", indent_lines(text, indent)),
                    Inserted::Moved { text, .. } => format!("{}{text}", " ".repeat(indent)),
                })
                .collect()
        };
        let mut inserts = inserts;
        let mut next = 0;
        if !starts_its_line(tree, first.start) {
            let all_go = removed.iter().all(|&removed| removed);
            let on_top = inserts.partition_point(|insert| all_go || insert.after == 0);
            let (on_top, rest) = inserts.split_at(on_top);
            inserts = rest;
            let mut text = lines(on_top).trim_start().to_string();
            let mut range = first.start..first.start;
            if all_go {
                next = 1;
                range.end = first.end_with_comments;
            } else {
                while removed[next] {
                    range.end = children[next].end_with_comments;
                    next += 1;
                    let start = tree.offsets.line_start(children[next].start);
                    if tree.src[range.end..start].contains('#') {
                        break;
                    }
                    range.end = children[next].start;
                }
                let follows = range.end == children[next].start;
                if text.is_empty() && !follows {
                    // A comment brought up beside the `-` or `:` would be its.
                    range.start = tree.node(id).after;
                    text.push('\n');
                } else if !text.is_empty() && follows {
                    text.push_str(&" ".repeat(indent));
                }
            }
            if !range.is_empty() || !text.is_empty() {
                self.replace(range, text);
            }
        }
        for (child, _) in children[next..]
            .iter()
            .zip(&removed[next..])
            .filter(|(_, &removed)| removed)
        {
            let start = tree.offsets.line_start(child.start);
            let end = child.end_with_comments;
            self.replace(start..end, String::new());
            // What is left ends with the line break before the child.
            self.final_line_break |= end == tree.src.len();
        }
        for group in inserts.chunk_by(|one, other| one.after == other.after) {
            let after = group[0].after;
            let at = match after.checked_sub(1) {
                Some(child) => children[child].end_with_comments,
                None => tree.past_kept_lines(tree.offsets.line_end(tree.node(id).after)),
            };
            let mut text = lines(group);
            let is_unterminated = at == tree.src.len()
                && !tree.src.ends_with('\n')
                && after.checked_sub(1).is_some_and(|child| !removed[child]);
            if is_unterminated && !self.final_line_break {
                if ends_without_a_line_break_in_a_block_scalar(tree) {
                    return Err(
                        "the file ends in a block scalar with no line break after it, \
                         whose value a line added after it would change for other readers",
                    );
                }
                self.final_line_break = true;
                text.insert(0, '\n');
            }
            self.insert(at, text);
        }
        Ok(())
    }

    /// Drops the `removed` children of the flow collection `id` and writes
    /// `inserts`, in `style`. Only the text between two children that stay, or
    /// between one and a bracket, is written anew, and only where something goes or
    /// comes; [`Between::joined`] says how.
    fn change_flow(
        &mut self,
        id: NodeId,
        children: &[Child],
        removed: &[bool],
        inserts: &[Insert],
        style: &FlowStyle,
    ) {
        let tree = self.tree;
        let node = tree.node(id);
        let mut inserts = inserts;
        let mut before = None;
        let staying = (0..children.len()).filter(|&child| !removed[child]);
        for after in staying.map(Some).chain([None]) {
            let first = before.map_or(0, |before| before + 1);
            let last = after.unwrap_or(children.len());
            let here = inserts.partition_point(|insert| insert.after <= last);
            let (added, rest) = inserts.split_at(here);
            inserts = rest;
            if first < last || !added.is_empty() {
                let between = Between {
                    gaps: (first..=last)
                        .map(|gap| flow_gap(tree, node, children, gap))
                        .collect(),
                    has_child_before: before.is_some(),
                    has_child_after: after.is_some(),
                    is_root: tree.root() == Some(id),
                    indent: flow_indent(tree, node, children, before),
                };
                let start = before.map_or(node.start + 1, |before| children[before].content_end);
                let end = after.map_or(node.end - 1, |after| children[after].start);
                self.replace(start..end, between.joined(added, style));
            }
            before = after;
        }
    }
}

/// A child to write into a collection.
struct Insert {
    /// How many of the collection's own children come before it.
    after: usize,
    text: Inserted,
}

enum Inserted {
    /// Written from the result, with no indentation of its own.
    Written(String),
    /// A child of the same collection, from its start, with its line breaks and
    /// indentation.
    Moved {
        text: String,
        /// The comment that follows it on its line in a flow collection, and the
        /// spaces before that. In a block one it is in `text`.
        comment: String,
    },
}

impl Insert {
    fn text(&self) -> &str {
        match &self.text {
            Inserted::Written(text) | Inserted::Moved { text, .. } => text,
        }
    }

    fn comment(&self) -> &str {
        match &self.text {
            Inserted::Written(_) => "",
            Inserted::Moved { comment, .. } => comment,
        }
    }
}

/// A value of the target to edit, and what is around it.
struct Place<'c, 't> {
    child: &'c Child,
    /// Its key, when it is a mapping's entry.
    key: Option<&'c Key>,
    /// How the flow collection it is in is written, when it is in one.
    style: Option<FlowStyle<'t>>,
    /// What the target writes here in the elements of the list the value is in,
    /// when it is in one.
    list: Option<&'c KeySpellings>,
}

/// Whether `tree` ends inside a literal or folded block scalar, with no line
/// break after it. Its value then has none at its end, so a line added after it
/// would change the value. Only a stripped one (`|-`) would be safe; it is not
/// told apart.
///
/// A scalar may follow it, as the empty value after a `? |` key does. A comment
/// indented less than its content ends it, and its end then stops at the
/// comment.
fn ends_without_a_line_break_in_a_block_scalar(tree: &Tree) -> bool {
    !tree.src.ends_with('\n')
        && tree.last_block_scalar_end().is_some_and(|end| {
            tree.src[end..]
                .trim_matches([' ', '\t', '\r', '\n'])
                .is_empty()
        })
}

/// The text between two neighbours of a flow collection, its brackets counted as
/// neighbours too, taken apart.
struct Gap<'t> {
    text: &'t str,
    /// The comment on the line the first neighbour ends on, with the white space
    /// before it.
    comment: &'t str,
    /// Whether the second neighbour is on a later line.
    breaks: bool,
    /// The whole lines between the two, without any comma.
    lines: String,
    /// What the second neighbour's line starts with, when it is on a later one.
    indent: &'t str,
    has_comma: bool,
    /// The comma on the line the first neighbour ends on, with the white space
    /// before it.
    comma: &'t str,
}

/// The gap before the child `at` of the flow collection `node`, or, past the last
/// one, before its closing bracket.
fn flow_gap<'t>(tree: &'t Tree, node: &Placed, children: &[Child], at: usize) -> Gap<'t> {
    let start = match at.checked_sub(1) {
        Some(before) => children[before].content_end,
        None => node.start + 1,
    };
    let end = children.get(at).map_or(node.end - 1, |child| child.start);
    let line_from = |at: usize| &tree.src[at..tree.offsets.line_end(at).min(end)];
    let is_blank = |c: char| c == ' ' || c == '\t';
    let ends_a_line = |line: &str| line.ends_with(['\r', '\n']);

    let first = line_from(start);
    let (before_comment, comment) = first.split_at(first.find('#').unwrap_or(first.len()));
    let spaces = before_comment.len() - before_comment.trim_end_matches(is_blank).len();
    let comment = match comment {
        "" => "",
        _ => first[before_comment.len() - spaces..].trim_end(),
    };
    let mut gap = Gap {
        text: &tree.src[start..end],
        comment,
        breaks: ends_a_line(first),
        lines: String::new(),
        indent: "",
        has_comma: before_comment.contains(','),
        comma: before_comment.find(',').map_or("", |at| &first[..=at]),
    };
    let mut at = start + first.len();
    while at < end {
        let line = line_from(at);
        at += line.len();
        let (indent, rest) = line.split_at(line.len() - line.trim_start_matches(is_blank).len());
        let after_comma = rest
            .strip_prefix(',')
            .map(|rest| rest.trim_start_matches(is_blank));
        gap.has_comma |= after_comma.is_some();
        if !ends_a_line(line) {
            gap.indent = indent;
        } else if after_comma.is_none_or(|rest| !rest.trim().is_empty()) {
            gap.lines.push_str(indent);
            gap.lines.push_str(after_comma.unwrap_or(rest));
        }
    }
    gap
}

/// What the lines of new children after the child `before` of the flow collection
/// `node` start with: what that child's own line does, or, when the opening bracket
/// is on it, the first line below the bracket that a child starts, or else spaces
/// up to the first child.
fn flow_indent(tree: &Tree, node: &Placed, children: &[Child], before: Option<usize>) -> String {
    let own_line = |child: &Child| {
        let start = tree.offsets.line_start(child.start);
        let line = &tree.src[start..child.start];
        let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
        (start > node.start).then(|| line[..indent].to_string())
    };
    before
        .and_then(|before| own_line(&children[before]))
        .or_else(|| {
            let mut starting = children
                .iter()
                .filter(|child| starts_its_line(tree, child.start));
            starting.find_map(own_line)
        })
        .unwrap_or_else(|| {
            let start = tree.offsets.line_start(children[0].start);
            let width = tree.src[start..children[0].start].chars().count();
            " ".repeat(width)
        })
}

/// What a flow collection holds between two children that stay, or one and a
/// bracket, with those that go.
struct Between<'t> {
    /// The text around the children that go, in order.
    gaps: Vec<Gap<'t>>,
    has_child_before: bool,
    has_child_after: bool,
    is_root: bool,
    /// What a line that has to be added starts with.
    indent: String,
}

impl Between<'_> {
    /// The text to put in place of all of it, with `added` written in. A comment
    /// belongs to the child it follows on a line, and goes or stays with that; one on
    /// a line of its own stays. New children get lines of their own where the text
    /// has a line break, and what stood on a new line still does.
    fn joined(&self, added: &[Insert], style: &FlowStyle) -> String {
        let (first, last) = (&self.gaps[0], &self.gaps[self.gaps.len() - 1]);
        let breaks = self.gaps.iter().any(|gap| gap.breaks);
        let mut text = String::new();
        let mut comment = first.comment;
        let mut follows_a_child = self.has_child_before;
        let mut comma = if first.comma.is_empty() {
            ","
        } else {
            first.comma
        };
        for insert in added {
            if breaks || !comment.is_empty() {
                text.push_str(if follows_a_child { comma } else { "" });
                text.push_str(comment);
                text.push('\n');
                text.push_str(&self.indent);
            } else {
                text.push_str(if follows_a_child {
                    style.comma
                } else {
                    first.text
                });
            }
            text.push_str(insert.text());
            comment = insert.comment();
            follows_a_child = true;
            comma = ",";
        }

        let lines: String = self.gaps.iter().map(|gap| gap.lines.as_str()).collect();
        // The closing bracket moves up to the last child's line where it was on the
        // line of one that goes.
        let on_a_new_line = !comment.is_empty()
            || !lines.is_empty()
            || if self.has_child_after {
                breaks
            } else {
                last.breaks
            };
        if on_a_new_line {
            let has_comma = self.has_child_after || last.has_comma;
            text.push_str(if follows_a_child && has_comma {
                comma
            } else {
                ""
            });
            text.push_str(comment);
            text.push('\n');
            text.push_str(&lines);
            let is_left_empty = !follows_a_child && !self.has_child_after;
            // Below a comment, saphyr refuses the bracket of an empty collection at
            // the indentation of the key it belongs to.
            let is_moved = is_left_empty && !self.is_root;
            let indent = self
                .gaps
                .iter()
                .rfind(|gap| gap.breaks && !is_moved)
                .map(|gap| gap.indent);
            text.push_str(indent.unwrap_or(&self.indent));
        } else if !follows_a_child {
            text.push_str(first.text);
        } else if self.has_child_after && !last.has_comma {
            text.push_str(style.comma);
        } else {
            text.push_str(last.text);
        }
        text
    }
}

/// Whether only spaces and tabs precede `pos` on its line.
fn starts_its_line(tree: &Tree, pos: usize) -> bool {
    tree.src[tree.offsets.line_start(pos)..pos]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

/// How the entries of a flow mapping or sequence are written, for adding or
/// replacing entries so they match.
#[derive(Clone, Copy)]
struct FlowStyle<'a> {
    /// What goes between two entries: a comma and the spaces around it.
    comma: &'a str,
    /// What goes between a key and its value: a colon and the spaces around it.
    colon: &'a str,
    /// Whether keys and strings are double-quoted and null is `null`, as in
    /// JSON.
    json: bool,
}

/// `src[start..end]`, if it is just `punctuation` with spaces or tabs around it.
fn bare<'a>(src: &'a str, start: usize, end: usize, punctuation: &str) -> Option<&'a str> {
    src.get(start..end)
        .filter(|text| text.trim_matches([' ', '\t']) == punctuation)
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
    fn of(tree: &Tree<'a>, entries: &Entries) -> Self {
        let last = entries.keys.len() - 1;
        let key = tree.node(entries.keys[last].node);
        let json = tree.src[key.start..].starts_with('"');
        let value = tree.node(entries.children[last].value);
        let colon = bare(tree.src, key.end, value.start, ":")
            .filter(|colon| !value.is_empty_scalar() && (json || !colon.ends_with(':')))
            .unwrap_or(": ");
        let comma = last
            .checked_sub(1)
            .and_then(|previous| {
                let end = entries.children[previous].content_end;
                bare(tree.src, end, key.start, ",")
            })
            .unwrap_or(if colon.ends_with(':') { "," } else { ", " });
        Self { comma, colon, json }
    }

    /// The style of `id`, a flow mapping or sequence in a collection written in
    /// `outer`, or in a block one: a mapping's as [`FlowStyle::of`] reads it; a
    /// sequence's comma from the separator after its first element, and the rest
    /// from that element, when it is a collection too or a double-quoted string.
    /// What it does not show is as in `outer`, or else `: ` and `, ` without
    /// quotes.
    fn of_value(editor: &Editor<'a>, id: NodeId, outer: Option<Self>) -> Self {
        let tree = editor.tree;
        let outer = outer.unwrap_or(Self {
            comma: ", ",
            colon: ": ",
            json: false,
        });
        match &tree.node(id).content {
            Content::Mapping { entries, .. } if !entries.is_empty() => editor
                .entries(id)
                .map_or(outer, |entries| Self::of(tree, &entries)),
            Content::Sequence { items, .. } if !items.is_empty() => {
                let first = tree.node(items[0].node);
                let inner = if first.is_flow_collection() {
                    let inner = Self::of_value(editor, items[0].node, Some(outer));
                    if outer.json && !inner.json {
                        outer
                    } else {
                        inner
                    }
                } else {
                    let is_quoted = tree.src[first.start..].starts_with('"');
                    Self {
                        json: outer.json || is_quoted,
                        ..outer
                    }
                };
                let comma = items
                    .get(1)
                    .and_then(|second| bare(tree.src, first.end, second.start, ","));
                Self {
                    comma: comma.unwrap_or(inner.comma),
                    ..inner
                }
            }
            _ => outer,
        }
    }

    /// `key: value` in this style, or `? key : value` when the key with the
    /// spaces before the colon runs past [`MAX_IMPLICIT_KEY_CHARS`]. YAML 1.2
    /// sets no limit in a flow mapping, but PyYAML and libyaml refuse such a
    /// key there too. That holds in JSON style as well, though JSON has no
    /// other way to write the key: the file is read as YAML.
    ///
    /// The key is written as `spelled`, or as a string without one, and in the
    /// value what `origin` says the target has as the target writes it.
    fn entry(
        &self,
        key: &str,
        spelled: Option<String>,
        value: &Node<YamlLeaf>,
        origin: &Origin,
    ) -> String {
        let value = self.value(value, origin);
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

    /// `value` written in flow form, nested collections included, with what
    /// `origin` says the target has as the target writes it.
    fn value(&self, value: &Node<YamlLeaf>, origin: &Origin) -> String {
        match value {
            Node::Map(map) => {
                let entries: Vec<String> = map
                    .iter()
                    .zip(origin.entries(map, Form::Flow))
                    .map(|((key, value), (spelled, origin))| {
                        self.entry(key, spelled, value, &origin)
                    })
                    .collect();
                format!("{{{}}}", entries.join(self.comma))
            }
            Node::Array(items) => {
                let items: Vec<String> = items
                    .iter()
                    .zip(origin.items(items))
                    .map(|(item, origin)| self.value(item, &origin))
                    .collect();
                format!("[{}]", items.join(self.comma))
            }
            Node::Leaf(leaf) => match (origin.scalar(leaf, Form::Flow), leaf) {
                (Some(text), _) => text.to_string(),
                (None, YamlLeaf::String(s)) => self.string(s),
                (None, YamlLeaf::Null) if self.json => "null".to_string(),
                (None, leaf) => emit_fragment(&Yaml::from(leaf)),
            },
        }
    }

    /// `s` as a scalar, double-quoted in a JSON-style mapping, and when it ends in
    /// a dash on its own (`tar xf -`), which saphyr refuses to read before a comma
    /// or bracket. saphyr leaves a string plain only when it holds no `"`, `\` or
    /// line break, so quoting its plain form needs no escapes.
    fn string(&self, s: &str) -> String {
        let emitted = emit_fragment(&yaml_string(s.to_string()));
        if (self.json || emitted.ends_with(" -")) && !emitted.starts_with('"') {
            format!("\"{emitted}\"")
        } else {
            emitted
        }
    }
}

/// `text`, the entry of `key` as [`emit_entry`] writes it, with the key
/// written as the target has it when that is a plain string (`<<:`, which YAML
/// 1.1 reads a quoted one apart from) or not a string (`200:`), so a re-render
/// does not turn it into one (`"200":`). A re-render drops a tag before the key,
/// which only `!!str` survives: the key is written as a string anyway. Any other
/// tag is refused, since the key's type may rest on it (`!!int "200"` is an
/// integer to PyYAML, a string to saphyr).
fn with_the_key_as_written(tree: &Tree, key: &Key, text: String) -> Result<String, &'static str> {
    match key_tag(tree, key.node) {
        KeyTag::None => {}
        KeyTag::Str => return Ok(text),
        KeyTag::Other => return Err("the key has a tag, which re-rendering the entry would drop"),
    }
    let written = if key.kind == KeyKind::String {
        match written_plain(tree, key.node, Form::Block) {
            Some(written) => written,
            None => return Ok(text),
        }
    } else {
        let node = tree.node(key.node);
        let written = &tree.src[node.start..node.end];
        if read_key(written) != Some((key.name.clone(), key.kind)) {
            return Err("the key's text does not read as the key on its own");
        }
        written
    };
    let emitted_key = emit_fragment(&yaml_string(key.name.clone()));
    let rest = text
        .strip_prefix(emitted_key.as_str())
        .ok_or("the re-rendered entry does not open with its key")?;
    Ok(format!("{written}{rest}"))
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

/// `key: value` as a block mapping's entry, unindented, with the key written as
/// `spelled`, or as a string without one, and in the value what `origin` says the
/// target has as the target writes it.
fn emit_entry(
    key: &str,
    spelled: Option<String>,
    value: &Node<YamlLeaf>,
    origin: Option<&Origin>,
) -> String {
    let text = YamlCodec::emit_entry(key, spelled, value, origin);
    text.trim_end_matches('\n').to_string()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{EditsInPlace, FormatKind, Written};
    use crate::test_support::within_a_minute;
    use rstest::rstest;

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
        let out = edit(text, &target, result, &Pairing::default())?;
        YamlCodec::reads_back(&out, result, Written::InPlace).map_err(|refusal| {
            Error::UnsafeEdit {
                kind: YamlCodec::KIND,
                refusal,
            }
        })?;
        Ok(out)
    }

    #[rstest]
    #[case::changed("a: 1\n", "a: 2\nb: 3\n")]
    #[case::pruned("a: 1  # a\nb: 2\n", "b: 2\n")]
    #[case::filled("{}\n", "a: 1\nb: 2\n")]
    #[case::of_another_kind("a: [1]\n", "a: {b: 1}\n")]
    #[case::emptied("a: 1\n", "{}\n")]
    fn a_byte_order_mark_before_the_document_stays(
        #[values("\u{feff}", "# c\n\u{feff}", "# c\n\u{feff}\u{feff}")] before: &str,
        #[case] text: &str,
        #[case] edited: &str,
    ) {
        let out = apply(&format!("{before}{text}"), &result(edited)).unwrap();
        assert_eq!(out, format!("{before}{edited}"));
    }

    #[rstest]
    #[case::changed("a: 1\n", "a: 2\nb: 3\n")]
    #[case::grown("a:\n  - 1\n", "a:\n  - 1\n  - 2\n")]
    fn a_byte_order_mark_after_the_document_stays(
        #[values("\u{feff}", "\u{feff}\n", "\u{feff}# c\n", "\u{feff}...\n")] after: &str,
        #[case] text: &str,
        #[case] edited: &str,
    ) {
        let out = apply(&format!("{text}{after}"), &result(edited)).unwrap();
        assert_eq!(out, format!("{edited}{after}"));
    }

    #[test]
    fn an_empty_mapping_goes_above_a_marked_document_end() {
        let out = apply("a: 1\n\u{feff}...\n", &result("{}\n")).unwrap();
        assert_eq!(out, "{}\n\u{feff}...\n");
    }

    #[test]
    fn a_key_goes_right_after_a_last_byte_order_mark() {
        let out = apply("# c\n\u{feff}", &result("b: 2\n")).unwrap();
        assert_eq!(out, "# c\n\u{feff}b: 2\n");
    }

    #[rstest]
    #[case::anchor("k: &a |\n")]
    #[case::tag_above("k: !!str\n  |\n")]
    fn what_precedes_an_empty_block_scalar_goes(#[case] text: &str) {
        assert_eq!(apply(text, &result("k: 1\n")).unwrap(), "k: 1\n");
    }

    #[rstest]
    #[case::at_the_end("k: &a # keep\n  | # c\n", "k: &a # keep\n  1 # c\n")]
    #[case::before_a_key("k: # keep\n  |+\n\nz: 1\n", "k: # keep\n  1\n\nz: 1\n")]
    #[case::with_blank_lines("k: # keep\n  # own\n  >-\n\n", "k: # keep\n  # own\n  1\n\n")]
    #[case::after_a_tag("k: !!str # keep\n  |\nb: 1\n", "k: # keep\n  1\nb: 1\n")]
    #[case::between_tag_and_anchor("k: !!null # keep\n  &a |\n", "k: # keep\n  &a 1\n")]
    #[case::after_anchor_and_tag("k: &a !!str # keep\n  |2+\n", "k: &a # keep\n  1\n")]
    #[case::below_a_tag("k: !!str\n  # keep\n  |\n", "k:\n  # keep\n  1\n")]
    #[case::around_a_tag("k: # a\n  !!str\n  # b\n  |\n", "k: # a\n  # b\n  1\n")]
    #[case::around_a_tag_in_crlf("k: # a\r\n  !!str\r\n  &a |\r\n", "k: # a\r\n  &a 1\r\n")]
    #[case::above_a_tag("k: # keep\n  !!str\n  |\n", "k: # keep\n  1\n")]
    #[case::beside_a_tag("k: # keep\n  !!str |\n", "k: # keep\n  1\n")]
    fn a_comment_before_an_empty_block_scalar_stays(#[case] text: &str, #[case] edited: &str) {
        assert_eq!(apply(text, &result(edited)).unwrap(), edited);
    }

    #[rstest]
    #[case::as_another_key_changes("a: [p: {x: 1, y}]\nb: 1\n", "a: [p: {x: 1, y}]\nb: 2\n")]
    #[case::as_its_list_changes("a: [p: {x: 0440, y}, q]\n", "a: [p: {x: 0440, y}, r]\n")]
    fn a_flow_mapping_in_a_pair_stays(#[case] text: &str, #[case] edited: &str) {
        assert_eq!(apply(text, &result(edited)).unwrap(), edited);
    }

    #[test]
    fn a_tab_after_a_colon_stays() {
        let edited = "a:\td  # a\nc:\t-1\n";
        let out = apply("a:\tb  # a\nc:\t-1\n", &result(edited)).unwrap();
        assert_eq!(out, edited);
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
            ("k: # c\n  &a\nz: 1\n", "k: # c\n  5\nz: 1\n"),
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
            let mut wanted = result(text);
            let two = Node::Leaf(YamlLeaf::Int(2));
            wanted.as_map_mut().unwrap().insert("b".to_string(), two);
            let refusal = apply(text, &wanted).unwrap_err().to_string();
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
    fn a_key_added_after_an_alias_goes_below_a_comment_indented_deeper_than_it() {
        let out = apply(
            "a: &x\n  p: 1\nb: *x\n  # c\n",
            &result("a:\n  p: 1\nb:\n  p: 1\no: 1\n"),
        )
        .unwrap();
        assert_eq!(out, "a: &x\n  p: 1\nb: *x\n  # c\no: 1\n");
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
        assert_eq!(out, "x:\n  {b: 2, }\n");
        let out = apply("{\n  a: 1\n}\n", &result("b: 2\n")).unwrap();
        assert_eq!(out, "{\n  b: 2\n}\n");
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
            "m:\n  a: &x {p: 1}\n  b: *x\n",
            &result("m: {a: {p: 1}, b: {p: 2}}\n"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            refusal.contains(" at `m.b`: the value is an alias"),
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

    // Asking every sibling's kind for each new key would read them all each time.
    #[test]
    fn adding_many_keys_to_a_long_mapping_scales() {
        let keys = |from: usize| -> String {
            (from..from + SCALE / 2)
                .map(|i| format!("{i}: v\n"))
                .collect()
        };
        let text = keys(0);
        let expected = text.clone() + &keys(SCALE / 2);
        let added = result(&expected);
        let out = within_a_minute(move || apply(&text, &added));
        assert_eq!(out.unwrap(), expected);
    }

    // An anchor, an alias to it, and another place for nearly every element.
    #[test]
    fn reordering_a_long_list_scales() {
        let element = |i: usize| match i % 3 {
            0 => format!("- &a{i} {{v: 0{i}}}\n"),
            1 => format!("- [{i}, x]  # c\n"),
            _ => format!("- name: n{i}\n  of: *a0\n"),
        };
        let list = |order: &mut dyn Iterator<Item = usize>| -> String {
            "l:\n- &a0 1\n".to_string() + &order.map(element).collect::<String>()
        };
        const ELEMENTS: usize = SCALE / 10;
        let text = list(&mut (1..=ELEMENTS));
        let reordered = result(&list(
            &mut (1..=ELEMENTS).rev().chain(ELEMENTS + 1..ELEMENTS * 2),
        ));
        let out = within_a_minute(move || apply(&text, &reordered));
        assert!(out.unwrap().contains("- [19999, x]  # c\n"));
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
            let tree = Tree::read(&text).unwrap();
            let editor = Editor {
                tree: &tree,
                lists: Lists::InPlace,
                anchors: &Anchors::of(&tree),
                lost: &BTreeSet::new(),
                losing: BTreeSet::new(),
                pairing: None,
                edits: Vec::new(),
                edited_lists: Vec::new(),
                path: DiagnosticPath::new(),
                final_line_break: false,
            };
            let entries = editor.entries(tree.root().unwrap()).unwrap();
            let ends = entries.children.iter().map(|child| child.end);
            ends.collect::<Vec<_>>()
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
