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

use std::collections::HashMap;
use std::ops::Range;

use indexmap::IndexMap;
use saphyr::Yaml;

use super::yaml::{
    emit_without_marker, key_string, read_key, reads_as_plain_key, resolved, yaml_string, KeyKind,
    YamlLeaf, MAX_IMPLICIT_KEY_CHARS,
};
use super::yaml_tree::{Content, NodeId, Placed, Tree};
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

    let tree =
        Tree::read(text).ok_or_else(|| refuse("where the target's values are is not clear"))?;
    let mut edits = Vec::new();
    match tree.root() {
        Some(root) if !tree.node(root).is_empty_scalar() && target_map.is_empty() => {
            edits.extend(fill_empty_root(&tree, tree.node(root), result_map));
        }
        Some(root) if !tree.node(root).is_empty_scalar() => {
            let mut editor = Editor {
                tree: &tree,
                edits,
                path: DiagnosticPath::new(),
                final_line_break: false,
            };
            editor.mapping(root, target_map, result_map)?;
            edits = editor.edits;
        }
        _ => edits.extend(append_to_empty(text, result_map)),
    }
    let newline = if mostly_crlf(text) { "\r\n" } else { "\n" };
    if newline == "\r\n" {
        for edit in &mut edits {
            edit.text = edit.text.replace('\n', "\r\n");
        }
    }

    let mut out = splice(text, edits).ok_or_else(|| refuse("two of its edits would overlap"))?;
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
        insert.push_str(&emit_entry(key, value, &KeySpellings::default()));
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
/// rather than its first key.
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
        .map(|(key, value)| emit_entry(key, value, &KeySpellings::default()))
        .collect();
    let line_start = tree.offsets.line_start(root.start);
    let marker = tree.src[line_start..root.start].trim_end_matches([' ', '\t']);
    let (start, lead) = if marker.is_empty() {
        (line_start, "")
    } else {
        (line_start + marker.len(), "\n")
    };
    Some(Edit {
        start,
        end: root.end,
        text: format!("{lead}{}", entries.join("\n")),
    })
}

/// One entry of a mapping being edited.
struct Child {
    /// Where its text starts, an explicit key's `?` and any anchor or tag before
    /// the key included.
    start: usize,
    /// Just past its `:`, when it has one.
    lead: Option<usize>,
    value: NodeId,
    /// Just past its last content.
    content_end: usize,
    /// Where its lines end: past the line of its last content, including a
    /// block scalar's trailing blank lines.
    end: usize,
    /// `end`, plus the comment lines after a block collection that are indented
    /// under it.
    end_with_comments: usize,
}

/// The key of a [`Child`].
struct Key {
    /// The key as the reader names it (see [`key_string`]).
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

/// Byte offset just past the line that `content_end` ends. A block scalar ends
/// after the indentation of the line that follows it, so a `content_end` with
/// only spaces before it on its line ends where that line starts.
fn line_after(tree: &Tree, content_end: usize) -> usize {
    let start = tree.offsets.line_start(content_end);
    if tree.src[start..content_end].bytes().all(|b| b == b' ') {
        start
    } else {
        tree.offsets.line_end(content_end)
    }
}

/// `end`, moved past the comment lines that directly follow it and are indented
/// deeper than the entry that starts at `start`.
fn past_indented_comments(tree: &Tree, start: usize, end: usize) -> usize {
    let indent = column(tree, start);
    let mut end = end;
    loop {
        let next = tree.offsets.line_end(end);
        let line = &tree.src[end..next];
        let body = line.trim_start_matches(' ');
        if !body.starts_with('#') || line.len() - body.len() <= indent {
            return end;
        }
        end = next;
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
    ///   over any anchor, tag or header there. With no `:` either, an explicit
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
                    return without_text(block.header_end);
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
    edits: Vec<Edit>,
    /// The key path of the mapping being edited.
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

    /// The entries of the mapping `id`, or `None` when it is not one or a key
    /// is not a scalar the reader names.
    fn entries(&self, id: NodeId) -> Option<Entries> {
        let tree = self.tree;
        let Content::Mapping { entries, .. } = &tree.node(id).content else {
            return None;
        };
        let mut out = Entries {
            keys: Vec::with_capacity(entries.len()),
            children: Vec::with_capacity(entries.len()),
            by_name: HashMap::with_capacity(entries.len()),
        };
        for entry in entries {
            let (name, kind) = key_of(tree, entry.key)?;
            let value = tree.node(entry.value);
            let end = line_after(tree, value.end);
            let end_with_comments = if value.is_block_collection() {
                past_indented_comments(tree, entry.start, end)
            } else {
                end
            };
            out.by_name.insert(name.clone(), out.keys.len());
            out.keys.push(Key {
                name,
                kind,
                node: entry.key,
            });
            out.children.push(Child {
                start: entry.start,
                lead: entry.colon_end,
                value: entry.value,
                content_end: value.end,
                end,
                end_with_comments,
            });
        }
        Some(out)
    }

    /// Edits the mapping `id` from `tmap` to `rmap`, both non-empty: drops,
    /// changes and adds its entries. Goes into mappings non-empty on both sides.
    fn mapping(
        &mut self,
        id: NodeId,
        tmap: &IndexMap<String, Node<YamlLeaf>>,
        rmap: &IndexMap<String, Node<YamlLeaf>>,
    ) -> Result<(), Error> {
        let tree = self.tree;
        let entries = self.entries(id).ok_or_else(|| Error::UnsafeEdit {
            kind: YamlCodec::KIND,
            refusal: Refusal::because("a key of the mapping is not a scalar").at(self.path.clone()),
        })?;
        let in_flow = !tree.node(id).is_block_collection();
        for (name, value) in rmap {
            let Some(old) = tmap.get(name).filter(|old| *old != value) else {
                continue;
            };
            let at = entries.find(name).ok_or_else(|| {
                refuse_at(
                    "the key has no entry in the target's text",
                    &self.path,
                    name,
                )
            })?;
            self.value(&entries, at, old, value, in_flow)?;
        }

        let removed: Vec<bool> = entries
            .keys
            .iter()
            .map(|key| !rmap.contains_key(&key.name))
            .collect();
        let added: Vec<(&String, &Node<YamlLeaf>)> = rmap
            .iter()
            .filter(|(name, _)| !tmap.contains_key(*name))
            .collect();
        let siblings = if added.is_empty() {
            KeySpellings::default()
        } else {
            KeySpellings::of_entries(&entries, tree)
        };
        let changed = if in_flow {
            let style = FlowStyle::of(tree, &entries);
            let added: Vec<String> = added
                .iter()
                .map(|(name, value)| style.entry(name, value, &siblings, &mut Vec::new()))
                .collect();
            self.change_flow(id, &entries.children, &removed, &added, &style)
        } else {
            let added: Vec<String> = added
                .iter()
                .map(|(name, value)| emit_entry(name, value, &siblings))
                .collect();
            self.change_block(&entries.children, &removed, &added)
        };
        changed.map_err(|stop| {
            let name = match stop.at {
                Some(child) => &entries.keys[child].name,
                None => added[0].0,
            };
            refuse_at(stop.why, &self.path, name)
        })
    }

    /// Edits the value of the entry `at` of `entries` from `old` to `new`, which
    /// differ. A block mapping the result empties, or an empty `{}` it fills, is
    /// re-rendered whole: deleting its last entry would leave `key:`, which reads
    /// as null, and an empty `{}` has no entry to add after.
    ///
    /// In a flow mapping, where a block entry would not parse, any other changed
    /// value is written in flow form in place of the old one. So is a value that
    /// was a flow collection in a block mapping, which keeps an anchor before it
    /// and a comment after it, unless it was an empty `{}` or `[]` the result
    /// fills: that is re-rendered as a block, since `{}` is how an emptied block
    /// mapping is written.
    fn value(
        &mut self,
        entries: &Entries,
        at: usize,
        old: &Node<YamlLeaf>,
        new: &Node<YamlLeaf>,
        in_flow: bool,
    ) -> Result<(), Error> {
        let tree = self.tree;
        let child = &entries.children[at];
        let name = &entries.keys[at].name;
        let value = tree.node(child.value);
        if let (Node::Map(old), Node::Map(new)) = (old, new) {
            if !old.is_empty() && !new.is_empty() {
                if matches!(value.content, Content::Alias(_)) {
                    return Err(refuse_at(
                        "the value is an alias to a mapping, which cannot be edited inside",
                        &self.path,
                        name,
                    ));
                }
                self.path.push(Step::Key(name.clone()));
                self.mapping(child.value, old, new)?;
                self.path.pop();
                return Ok(());
            }
        }
        let keys = KeySpellings::of(tree, child.value);
        if keys.cannot_spell(new, &mut Vec::new()) {
            return Err(refuse_at(KEY_OF_UNKNOWN_TYPE, &self.path, name));
        }
        let stays_flow = value.is_flow_collection() && !fills_an_empty_collection(old, new);
        let style = if in_flow {
            Some(FlowStyle::of(tree, entries))
        } else {
            stays_flow.then(|| FlowStyle::of_value(self, child.value))
        };
        if let Some(style) = style {
            let text = style.value(new, &keys, &mut Vec::new());
            self.edits
                .push(ValueSlot::of(tree, child, in_flow).holding(&text));
            return Ok(());
        }
        if matches!((old, new), (Node::Leaf(_), Node::Leaf(_))) {
            let text = YamlCodec::emit(new);
            let slot = ValueSlot::of(tree, child, in_flow);
            self.edits.push(slot.holding(text.trim_end_matches('\n')));
            return Ok(());
        }
        let key = &entries.keys[at];
        let entry = with_the_key_as_written(tree, key, emit_entry(name, new, &keys.under(name)))
            .map_err(|why| refuse_at(why, &self.path, name))?;
        let line_start = tree.offsets.line_start(child.start);
        let (start, text) = if starts_its_line(tree, child.start) {
            let line = &tree.src[line_start..];
            let indent = line.len() - line.trim_start_matches(' ').len();
            (line_start, indent_lines(&entry, indent))
        } else {
            let text = indent_lines(&entry, column(tree, child.start));
            (child.start, text.trim_start().to_string())
        };
        self.replace(start..child.end, format!("{text}\n"));
        Ok(())
    }

    /// Drops the `removed` children of a block mapping, each with its lines,
    /// and writes the `added` ones, unindented texts, after its last child.
    /// When the first child shares its line with what holds the mapping
    /// (`: a: 1`), what follows it moves up to where it was.
    fn change_block(
        &mut self,
        children: &[Child],
        removed: &[bool],
        added: &[String],
    ) -> Result<(), Stop> {
        let tree = self.tree;
        let (first, last) = (&children[0], &children[children.len() - 1]);
        let indent = column(tree, first.start);
        let lines = |added: &[String]| -> String {
            added
                .iter()
                .map(|entry| format!("{}\n", indent_lines(entry, indent)))
                .collect()
        };
        let mut next = 0;
        if !starts_its_line(tree, first.start) && removed[0] {
            if removed.iter().all(|&removed| removed) {
                let text = lines(added);
                self.replace(
                    first.start..last.end_with_comments,
                    text.trim_start().to_string(),
                );
                return Ok(());
            }
            let moved_up = loop {
                let after = children[next].end_with_comments;
                next += 1;
                let rest = tree.src[after..].trim_start_matches([' ', '\t', '\r', '\n']);
                let after = tree.src.len() - rest.len();
                if after != children[next].start || !removed[next] {
                    break after;
                }
            };
            self.replace(first.start..moved_up, String::new());
        }
        for (child, _) in children[next..]
            .iter()
            .zip(&removed[next..])
            .filter(|(_, &removed)| removed)
        {
            let line_start = tree.offsets.line_start(child.start);
            self.replace(line_start..child.end_with_comments, String::new());
        }
        if added.is_empty() {
            return Ok(());
        }
        let at = last.end_with_comments;
        let mut text = lines(added);
        if at == tree.src.len() && !tree.src.ends_with('\n') && !removed[children.len() - 1] {
            if ends_in_a_block_scalar(tree) {
                return Err(Stop {
                    why: "the file ends in a block scalar with no line break after it, \
                          whose value a line added after it would change for other readers",
                    at: None,
                });
            }
            if !self.final_line_break {
                self.final_line_break = true;
                text.insert(0, '\n');
            }
        }
        self.insert(at, text);
        Ok(())
    }

    /// Drops the `removed` children of the flow mapping `id` and writes the
    /// `added` ones, in `style`, after the last child it keeps.
    fn change_flow(
        &mut self,
        id: NodeId,
        children: &[Child],
        removed: &[bool],
        added: &[String],
        style: &FlowStyle,
    ) -> Result<(), Stop> {
        let node = self.tree.node(id);
        let flow = FlowChildren {
            tree: self.tree,
            open: node.start,
            close: node.end - 1,
            children,
        };
        let removals = flow.removals(removed)?;
        for removal in &removals {
            self.replace(removal.clone(), String::new());
        }
        if !added.is_empty() {
            self.edits
                .extend(flow.additions(removed, &removals, added, style));
        }
        Ok(())
    }
}

/// Why a collection's children cannot be edited, at one of them or, with none,
/// at the first added.
struct Stop {
    why: &'static str,
    at: Option<usize>,
}

/// The key `id` as the reader names it, and its kind.
fn key_of(tree: &Tree, id: NodeId) -> Option<(String, KeyKind)> {
    let key = tree.scalar(id)?;
    let Yaml::Value(scalar) = &*resolved(&key) else {
        return None;
    };
    Some((key_string(scalar).ok()?, KeyKind::of(scalar)))
}

/// Whether `tree` ends inside a literal or folded block scalar. One that ends
/// the text with no line break after it has none at the end of its value, so a
/// line added after it would change the value. Only a stripped one (`|-`) would be
/// safe; it is not told apart.
///
/// A scalar may follow it, as the empty value after a `? |` key does. A comment
/// indented less than its content ends it, and its end then stops at the
/// comment.
fn ends_in_a_block_scalar(tree: &Tree) -> bool {
    tree.last_block_scalar_end().is_some_and(|end| {
        tree.src[end..]
            .trim_matches([' ', '\t', '\r', '\n'])
            .is_empty()
    })
}

/// The children of a flow mapping an [`Editor`] edits, and where its brackets
/// are.
struct FlowChildren<'a> {
    tree: &'a Tree<'a>,
    open: usize,
    close: usize,
    children: &'a [Child],
}

impl FlowChildren<'_> {
    /// The text to remove for the `removed` entries, one range per run
    /// of neighbouring entries, so a run never splits the separators between
    /// them, or the reason it cannot be done and the entry it stops at. In order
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
    fn removals(&self, removed: &[bool]) -> Result<Vec<Range<usize>>, Stop> {
        let (tree, children) = (self.tree, self.children);
        let (src, offsets) = (tree.src, &tree.offsets);
        let mut removals = Vec::new();
        let mut next = 0;
        while let Some(first) = removed[next..].iter().position(|&r| r).map(|i| next + i) {
            let after = removed[first..]
                .iter()
                .position(|&r| !r)
                .map_or(children.len(), |i| first + i);
            next = after;
            let stop = Stop {
                why: FLOW_COMMENT,
                at: Some(first),
            };
            let start = children[first].start;
            let end = children[after - 1].content_end;
            let separator_after = children.get(after).map(|child| &src[end..child.start]);
            let removal = if starts_its_line(tree, start) && ends_its_line(tree, end) {
                let last = &children[children.len() - 1];
                let takes_the_last_entry = after == children.len()
                    && comma_between(src, last.content_end, self.close).is_none();
                if takes_the_last_entry && first > 0 {
                    let kept_comma = comma_between(src, children[first - 1].content_end, start);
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
                start..children[after].start
            } else if first > 0 && !src[children[first - 1].content_end..start].contains('#') {
                children[first - 1].content_end..end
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
                    None if after == children.len() => start..end,
                    None => return Err(stop),
                }
            } else {
                return Err(stop);
            };
            removals.push(removal);
        }
        Ok(removals)
    }

    /// The edits that add the `added` entries, written in the mapping's own
    /// style (see [`FlowStyle::of`]), after the last entry not `removed`, once
    /// `removals` are made. Where the closing bracket then follows that entry
    /// on its line, they go there, before any trailing comma (`{a: 1, b: 2}`).
    /// Otherwise each goes on a line of its own after that entry's line,
    /// indented like it, with a comma added after the entry if it has none and
    /// a trailing comma if the mapping's last entry had one. With no entry
    /// kept, they go right after the opening bracket.
    fn additions(
        &self,
        removed: &[bool],
        removals: &[Range<usize>],
        added: &[String],
        style: &FlowStyle,
    ) -> Vec<Edit> {
        let (tree, children) = (self.tree, self.children);
        let (src, offsets) = (tree.src, &tree.offsets);
        let insert = |at: usize, text: String| Edit {
            start: at,
            end: at,
            text,
        };
        let Some(kept) = removed.iter().rposition(|&removed| !removed) else {
            return vec![insert(self.open + 1, added.join(style.comma))];
        };
        let anchor = children[kept].content_end;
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
        let last = &children[children.len() - 1];
        let trailing_comma = comma_between(src, last.content_end, self.close).is_some();
        let start = children[kept].start;
        let line_start = offsets.line_start(start);
        let indent = if starts_its_line(tree, start) {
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

/// Whether only spaces and tabs precede `pos` on its line.
fn starts_its_line(tree: &Tree, pos: usize) -> bool {
    tree.src[tree.offsets.line_start(pos)..pos]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
}

/// Whether nothing but a comma, a comment, spaces and tabs follow `pos` on its
/// line.
fn ends_its_line(tree: &Tree, pos: usize) -> bool {
    let rest = tree.src[pos..tree.offsets.line_end(pos)].trim_start_matches([' ', '\t']);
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

    /// The style of `id`, a flow mapping or sequence that is the value of a
    /// block mapping's entry, read off its own entries: a mapping's as
    /// [`FlowStyle::of`] reads them, a sequence's comma from the separator
    /// after its first item, and double quotes from a double-quoted first item.
    /// What it does not show is `: ` and `, `, without quotes.
    fn of_value(editor: &Editor<'a>, id: NodeId) -> Self {
        let tree = editor.tree;
        let default = Self {
            comma: ", ",
            colon: ": ",
            json: false,
        };
        match &tree.node(id).content {
            Content::Mapping { entries, .. } if !entries.is_empty() => editor
                .entries(id)
                .map_or(default, |entries| Self::of(tree, &entries)),
            Content::Sequence { items, .. } if !items.is_empty() => {
                let first = tree.node(items[0].node);
                let comma = items
                    .get(1)
                    .and_then(|second| bare(tree.src, first.end, second.start, ","));
                Self {
                    comma: comma.unwrap_or(default.comma),
                    json: tree.src[first.start..].starts_with('"'),
                    ..default
                }
            }
            _ => default,
        }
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
/// written as the target has it when that key is not a string (`200:`),
/// so a re-render does not turn it into one (`"200":`). A re-render drops a
/// tag before the key, which only `!!str` survives: the key is written as a
/// string anyway. Any other tag is refused, since the key's type may rest on
/// it (`!!int "200"` is an integer to PyYAML, a string to saphyr).
fn with_the_key_as_written(tree: &Tree, key: &Key, text: String) -> Result<String, &'static str> {
    match key_tag(tree, key.node) {
        KeyTag::None => {}
        KeyTag::Str => return Ok(text),
        KeyTag::Other => return Err("the key has a tag, which re-rendering the entry would drop"),
    }
    let node = tree.node(key.node);
    let written = &tree.src[node.start..node.end];
    if key.kind == KeyKind::String {
        return Ok(text);
    }
    if read_key(written) != Some((key.name.clone(), key.kind)) {
        return Err("the key's text does not read as the key on its own");
    }
    let emitted_key = emit_fragment(&yaml_string(key.name.clone()));
    let rest = text
        .strip_prefix(emitted_key.as_str())
        .ok_or("the re-rendered entry does not open with its key")?;
    Ok(format!("{written}{rest}"))
}

/// The tag of a key, or of the scalar it is an alias to.
#[derive(Clone, Copy, PartialEq)]
enum KeyTag {
    None,
    Str,
    Other,
}

fn key_tag(tree: &Tree, key: NodeId) -> KeyTag {
    match &tree.resolved(key).tag {
        None => KeyTag::None,
        Some(placed) if placed.tag.is_yaml_core_schema() && placed.tag.suffix == "str" => {
            KeyTag::Str
        }
        Some(_) => KeyTag::Other,
    }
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
    /// The key `id`, of `kind`. A number or bool written as an alias is
    /// [`Spelled::Unknown`]: its text is `*name`, which is not the key's.
    fn of(tree: &Tree, id: NodeId, kind: KeyKind) -> Self {
        let node = tree.node(id);
        let is_alias = matches!(node.content, Content::Alias(_));
        if key_tag(tree, id) == KeyTag::Other || (kind != KeyKind::String && is_alias) {
            return Spelled::Unknown;
        }
        Spelled::As {
            text: tree.src[node.start..node.end].to_string(),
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
    /// The keys of `id`, a value in the target, at and below the empty path.
    fn of(tree: &Tree, id: NodeId) -> Self {
        let mut keys = KeySpellings::default();
        keys.add(tree, id, &mut Vec::new());
        keys
    }

    /// The keys of the target mapping whose `entries` these are, at the empty
    /// path, for the keys added to it.
    fn of_entries(entries: &Entries, tree: &Tree) -> Self {
        let known = entries
            .keys
            .iter()
            .map(|key| (key.name.clone(), Spelled::of(tree, key.node, key.kind)))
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

    fn add(&mut self, tree: &Tree, id: NodeId, path: &mut Vec<Option<String>>) {
        match &tree.resolved(id).content {
            Content::Mapping { entries, .. } => {
                self.maps.entry(path.clone()).or_default();
                for entry in entries {
                    let Some((name, kind)) = key_of(tree, entry.key) else {
                        continue;
                    };
                    let spelled = Spelled::of(tree, entry.key, kind);
                    let known = self.maps.entry(path.clone()).or_default();
                    let seen = known.entry(name.clone()).or_insert_with(|| spelled.clone());
                    if seen.kind() != spelled.kind() {
                        *seen = Spelled::Unknown;
                    }
                    path.push(Some(name));
                    self.add(tree, entry.value, path);
                    path.pop();
                }
            }
            Content::Sequence { items, .. } => {
                path.push(None);
                for item in items {
                    self.add(tree, item.node, path);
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

/// `key: value` as a block mapping's entry, unindented, its keys spelled as
/// `keys` spells them, the entry's own at the empty path.
fn emit_entry(key: &str, value: &Node<YamlLeaf>, keys: &KeySpellings) -> String {
    let entry = Node::Map(IndexMap::from([(key.to_string(), value.clone())]));
    let spell = |path: &[Option<String>], key: &str| keys.spell(path, key);
    let text = YamlCodec::emit_spelled(&entry, &spell);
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
            let tree = Tree::read(&text).unwrap();
            let editor = Editor {
                tree: &tree,
                edits: Vec::new(),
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
