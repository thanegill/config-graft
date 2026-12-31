//! Comment-preserving TOML writer.
//!
//! Instead of re-emitting the reconciled tree (which would drop comments), this
//! mutates `toml_edit`'s `DocumentMut` -- a format-preserving document model -- in
//! place: only the keys that actually changed are touched, so every untouched
//! line (whole-line and inline comments, blank lines, quoting, table headers) is
//! left byte-for-byte intact. This is simpler than the YAML editor's byte-span
//! splicing because the document model tracks formatting for us.
//!
//! Safety: a wrong edit would corrupt a user's config, so the edited text is
//! **re-parsed and refused unless it parses back to exactly the reconciled
//! `result`** (by [`EditsInPlace::reads_back`](super::EditsInPlace::reads_back),
//! as for YAML); any edit this writer cannot make correctly is refused as an
//! [`Error::UnsafeEdit`] before anything is written.

use std::collections::{HashMap, HashSet};
use std::mem;

use indexmap::IndexMap;
use toml_edit::{Array, ArrayOfTables, Decor, DocumentMut, InlineTable, Item, Table, Value};

use super::toml::{decode_table, decode_value, encode_table, node_to_value, Toml, TomlLeaf};
use super::{mostly_crlf, Format};
use crate::error::{Error, Refusal};
use crate::reconcile::{origins, Pairing};
use crate::value::Node;

/// Apply `result` onto the original TOML `text`, preserving comments/formatting
/// on untouched regions. Returns `Err(Error::UnsafeEdit)` (caller must not write)
/// when the document can't be edited; the caller checks that the edited text
/// reads back as `result`. `pairing` says which of TARGET's records the merge made
/// each of the result's from.
pub(super) fn edit(
    text: &str,
    result: &Node<TomlLeaf>,
    pairing: &Pairing,
) -> Result<String, Error> {
    let rmap = result
        .as_map()
        .ok_or_else(|| refuse("the result is not a table"))?;
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|_| refuse("the target no longer parses"))?;

    let mut editor = Editor {
        pairing: Some(pairing),
        comments: Vec::new(),
    };
    editor.merge_table(doc.as_table_mut(), rmap);
    editor.place_comments(&mut doc);

    let out = doc.to_string();
    // `toml_edit` prints every line ending as LF but keeps a multi-line string's
    // source text, which may hold a CRLF already.
    if mostly_crlf(text) {
        return Ok(out.replace("\r\n", "\n").replace('\n', "\r\n"));
    }
    Ok(out)
}

fn refuse(why: &'static str) -> Error {
    Error::UnsafeEdit {
        kind: Toml::KIND,
        refusal: Refusal::because(why),
    }
}

/// The edit of one document.
///
/// `toml_edit` keeps the comments above a key or a header with it, so removing one
/// would take along all that stands above it, the file's own header included. Only
/// the comment directly above it is about it: what a blank line sets apart (see
/// [`set_apart`]) is handed to whatever comes next.
struct Editor<'p> {
    /// The merge's pairing of what is being edited, when it paired any record there.
    pairing: Option<&'p Pairing>,
    /// Comments for the next header, each with the least position (`toml_edit`'s
    /// count of the document's headers) that header can have.
    comments: Vec<(usize, String)>,
}

impl Editor<'_> {
    /// Reconcile one TOML table toward `desired`, mutating it in place. Recurses
    /// into sub-tables present on both sides so their inner comments survive. A
    /// sub-table the result empties is made explicit: a dotted or implicit table
    /// with no entries prints as nothing.
    fn merge_table(&mut self, table: &mut Table, desired: &IndexMap<String, Node<TomlLeaf>>) {
        let mut comments = String::new();
        self.merge_entries(table, desired, &mut comments);
        if !comments.is_empty() {
            let after = table.position().unwrap_or(0) + 1;
            self.comments.push((after, comments));
        }
    }

    /// [`Editor::merge_table`] for the entries of `table`, or of a dotted table,
    /// whose lines stand among those of the table it is in. `comments` holds what
    /// removed lines leave for the next line that stays.
    fn merge_entries(
        &mut self,
        table: &mut Table,
        desired: &IndexMap<String, Node<TomlLeaf>>,
        comments: &mut String,
    ) {
        for (mut key, item) in table.iter_mut() {
            let outer = self.pairing;
            self.pairing = outer.and_then(|pairing| pairing.key(key.get()));
            match (item, desired.get(key.get())) {
                (Item::Table(sub), Some(Node::Map(m))) => {
                    if sub.is_dotted() {
                        self.merge_entries(sub, m, comments);
                    } else {
                        self.merge_table(sub, m);
                    }
                    if sub.is_empty() {
                        sub.set_implicit(false);
                        sub.set_dotted(false);
                    }
                }
                (Item::Value(_), Some(_)) => put_above(comments, key.leaf_decor_mut()),
                (Item::ArrayOfTables(records), Some(Node::Array(results)))
                    if are_records(results) =>
                {
                    self.merge_records(records, results);
                }
                (item, _) => self.leave_comments(key.leaf_decor(), item, comments),
            }
            self.pairing = outer;
        }
        table.retain(|key, _| desired.contains_key(key));
        for (key, node) in desired {
            let kept = match (table.get(key), node) {
                (Some(Item::Table(_)), Node::Map(_)) => true,
                (Some(Item::ArrayOfTables(_)), Node::Array(results)) => are_records(results),
                (Some(item), _) => item_eq(item, node),
                (None, _) => false,
            };
            if !kept {
                let outer = self.pairing;
                self.pairing = outer.and_then(|pairing| pairing.key(key));
                self.set_or_insert(table, key, node, comments);
                self.pairing = outer;
            }
        }
    }

    /// Reconcile an array of tables toward `results`, which are all maps, a
    /// `[[header]]` for each. A record equal to a result keeps its text, one that
    /// changed (see [`origins`]) is edited key by key, a new one goes after the
    /// one before it, and one left over is removed.
    fn merge_records(&mut self, records: &mut ArrayOfTables, results: &[Node<TomlLeaf>]) {
        let read: Vec<Node<TomlLeaf>> = records
            .iter()
            .map(|record| decode_table(record).expect("a parsed table holds no empty item"))
            .collect();
        let pairs = origins(self.pairing, &read, results);
        let is_unchanged = |(original, result): (&Option<usize>, &Node<TomlLeaf>)| {
            original.is_some_and(|original| read[original] == *result)
        };
        let unchanged: Vec<bool> = pairs.iter().zip(results).map(is_unchanged).collect();
        drop(read);

        let mut originals: Vec<Option<Table>> = mem::take(records).into_iter().map(Some).collect();
        let positions: Vec<Vec<usize>> = originals
            .iter()
            .flatten()
            .map(|original| {
                let mut headers = Vec::new();
                collect_table_headers(original, &mut headers);
                let mut positions: Vec<usize> = headers.into_iter().map(|(at, _)| at).collect();
                positions.sort_unstable();
                positions
            })
            .collect();

        // `toml_edit` prints by position. A new record takes that of one removed there,
        // or shares that of the last header of the record before it. In another order,
        // or with a new record before them all, the records share out the positions.
        let removed: Vec<bool> = {
            let stay: HashSet<usize> = pairs.iter().flatten().copied().collect();
            (0..originals.len())
                .map(|original| !stay.contains(&original))
                .collect()
        };
        let outer = self.pairing;
        let in_place = pairs.iter().flatten().is_sorted() && (pairs[0].is_some() || removed[0]);
        let mut next = 0;
        let mut last = 0;
        for (i, (result, original)) in results.iter().zip(&pairs).enumerate() {
            let Some(result) = result.as_map() else {
                continue;
            };
            let table = match original.and_then(|original| originals[original].take()) {
                Some(mut table) => {
                    if !unchanged[i] {
                        self.pairing = outer.and_then(|pairing| pairing.below(i));
                        self.merge_table(&mut table, result);
                    }
                    table
                }
                None => {
                    let mut table = encode_table(result);
                    if removed.get(next) == Some(&true) {
                        last = positions[next][0];
                        next += 1;
                    }
                    table.set_position(last);
                    table
                }
            };
            if let Some(original) = *original {
                next = original + 1;
                last = positions[original].last().copied().unwrap_or(last);
            }
            records.push(table);
        }
        self.pairing = outer;
        for original in originals.into_iter().flatten() {
            self.leave_header_comments(&Item::Table(original));
        }
        if !in_place {
            renumber(records, &pairs, positions.into_iter().flatten().collect());
        }
    }

    /// Set `key` to `node`, preserving the existing value's decor (leading
    /// whitespace and any inline comment) when the slot already holds a
    /// scalar/array/inline value. New keys -- and replacements of a `[section]`
    /// table, which keep the comments about its header -- are inserted canonically, a
    /// new line below `comments`, if there are any.
    fn set_or_insert(
        &mut self,
        table: &mut Table,
        key: &str,
        node: &Node<TomlLeaf>,
        comments: &mut String,
    ) {
        if let Some(Item::Value(old)) = table.get_mut(key) {
            self.merge_value(old, node);
            return;
        }
        let mut item = Toml::encode(node);
        let Some(value) = item.as_value_mut() else {
            table.insert(key, item);
            return;
        };
        let header = match table.get(key) {
            Some(Item::Table(old)) => old.decor().clone(),
            _ => Decor::default(),
        };
        if let Some(suffix) = header.suffix() {
            value.decor_mut().set_suffix(suffix.clone());
        }
        let (_, about) = split_at_last_blank_line(prefix(&header));
        table.insert(key, item);
        let mut key = table.key_mut(key).expect("the key just inserted");
        key.leaf_decor_mut().set_prefix(about);
        put_above(comments, key.leaf_decor_mut());
    }

    /// Reconcile `value` toward `node`, which it is not equal to, keeping what stands
    /// around it, its comment included.
    fn merge_value(&mut self, value: &mut Value, node: &Node<TomlLeaf>) {
        match (&mut *value, node) {
            (Value::Array(array), Node::Array(results)) => self.merge_array(array, results),
            (Value::InlineTable(table), Node::Map(desired)) => {
                self.merge_inline_table(table, desired)
            }
            _ => {
                let mut new_value = node_to_value(node);
                *new_value.decor_mut() = value.decor().clone();
                *value = new_value;
            }
        }
    }

    /// [`Editor::merge_value`] for an inline table, spaced anew where it gains or loses
    /// a key.
    fn merge_inline_table(
        &mut self,
        table: &mut InlineTable,
        desired: &IndexMap<String, Node<TomlLeaf>>,
    ) {
        let held = table.len();
        table.retain(|key, _| desired.contains_key(key));
        let same_keys = table.len() == held && held == desired.len();
        for (key, node) in desired {
            match table.get_mut(key) {
                Some(value) if decode_value(value) == *node => {}
                Some(value) => {
                    let outer = self.pairing;
                    self.pairing = outer.and_then(|pairing| pairing.key(key));
                    self.merge_value(value, node);
                    self.pairing = outer;
                    if let Value::InlineTable(sub) = value {
                        sub.set_dotted(sub.is_dotted() && !sub.is_empty());
                    }
                }
                None => {
                    table.insert(key, node_to_value(node));
                }
            }
        }
        if !same_keys {
            table.fmt();
        }
    }

    /// [`Editor::merge_value`] for an array. An element equal to a result keeps its text
    /// and the comments above it and on its line, and moves with them; one that changed
    /// (see [`origins`]) is edited in place; one left over goes with them, as a
    /// removed key does. A new one gets a line of its own where the array gives its
    /// elements one.
    fn merge_array(&mut self, array: &mut Array, results: &[Node<TomlLeaf>]) {
        let read: Vec<Node<TomlLeaf>> = array.iter().map(decode_value).collect();
        let pairs = origins(self.pairing, &read, results);
        let (mut line, mut elements, mut closing) = split_array(array);

        // An array without elements but with lines gives new ones lines of their own too,
        // below any comment in it.
        let mut comments = String::new();
        let own_line = match closing.rfind('\n') {
            Some(last_line) if elements.is_empty() => {
                let bracket = closing.split_off(last_line);
                comments = mem::replace(&mut closing, bracket);
                let indent = |line: &str| line[..line.len() - line.trim_start().len()].to_owned();
                let comment = comments.lines().rev().find(|line| !line.trim().is_empty());
                let indent = comment.map_or_else(|| indent(&closing[1..]) + "  ", indent);
                Some(format!("\n{indent}"))
            }
            _ => elements.iter().rev().find_map(|element| {
                let line = element.above.rfind('\n')?;
                Some(element.above[line..].to_owned())
            }),
        };
        let first = match elements.first() {
            Some(element) if !element.above.contains('\n') => element.above.clone(),
            _ => comments + own_line.as_deref().unwrap_or_default(),
        };
        let next = own_line.unwrap_or_else(|| match elements.get(1) {
            Some(element) => element.above.clone(),
            None => " ".to_owned(),
        });

        let stay: HashSet<usize> = pairs.iter().flatten().copied().collect();
        let mut apart = String::new();
        // The line break of removed elements, for the next one, if it was on their line.
        let mut line_break = None;
        for (i, element) in elements.iter_mut().enumerate() {
            let own_break = element
                .above
                .rfind('\n')
                .map(|at| element.above[at..].to_owned());
            if !stay.contains(&i) {
                push_comments(&mut apart, set_apart(lines_below(&element.above)));
                line_break = own_break.or(line_break);
                continue;
            }
            if let (None, Some(line_break)) = (own_break, line_break.take()) {
                element.above = line_break;
            }
            if !apart.is_empty() {
                push_comments(&mut apart, lines_below(&element.above));
                element.above = format!("\n{}", mem::take(&mut apart));
            }
        }
        if !apart.is_empty() {
            push_comments(&mut apart, lines_below(&closing));
            closing = format!("\n{apart}");
        }

        let outer = self.pairing;
        array.clear();
        let mut elements: Vec<Option<Element>> = elements.into_iter().map(Some).collect();
        for (i, (result, original)) in results.iter().zip(&pairs).enumerate() {
            let taken = original.and_then(|original| elements[original].take());
            let mut element = taken.unwrap_or_else(|| Element {
                above: next.clone(),
                value: node_to_value(result),
                after: String::new(),
            });
            if original.is_some_and(|original| read[original] != *result) {
                self.pairing = outer.and_then(|pairing| pairing.below(i));
                self.merge_value(&mut element.value, result);
            }
            if !element.above.contains('\n') {
                if line.contains('#') {
                    element.above = "\n".to_owned();
                } else if i == 0 {
                    element.above.clone_from(&first);
                } else if *original == Some(0) {
                    element.above.clone_from(&next);
                }
            } else if original.is_none() && i == 0 {
                element.above.clone_from(&first);
            }
            element.value.decor_mut().set_prefix(line + &element.above);
            array.push_formatted(element.value);
            line = element.after;
        }
        self.pairing = outer;
        if line.contains('#') && !closing.contains('\n') {
            closing.insert(0, '\n');
        }
        if read.is_empty() && !closing.contains('\n') {
            closing.clear();
        }
        array.set_trailing(line + &closing);
        array.set_trailing_comma(array.trailing_comma() && !array.is_empty());
    }

    /// Keeps the comments set apart from `item`, which is about to be removed or
    /// replaced: those above its own lines in `comments`, those above its headers
    /// for the next header. `decor` is its key's. What stands between two headers
    /// of `item` with no other header there goes with it.
    fn leave_comments(&mut self, decor: &Decor, item: &Item, comments: &mut String) {
        match item {
            Item::Value(_) => push_comments(comments, set_apart(prefix(decor))),
            Item::Table(table) if table.is_dotted() => {
                for (key, item) in table.iter() {
                    let decor = table.key(key).expect("a key of the table").leaf_decor();
                    self.leave_comments(decor, item, comments);
                }
            }
            _ => self.leave_header_comments(item),
        }
    }

    /// [`Editor::leave_comments`] for a table or an array of tables.
    fn leave_header_comments(&mut self, item: &Item) {
        let mut headers = Vec::new();
        collect_headers(item, &mut headers);
        headers.sort_unstable_by_key(|(position, _)| *position);
        let mut last = None;
        for (position, decor) in headers {
            let apart = set_apart(prefix(decor));
            if !apart.is_empty() && last.is_none_or(|last| last + 1 < position) {
                self.comments.push((position, apart.to_owned()));
            }
            last = Some(position);
        }
    }

    /// Puts the comments left for the next header above it: the first the document
    /// had that stays, else the first added after all of those, else the document's
    /// end.
    fn place_comments(mut self, doc: &mut DocumentMut) {
        if self.comments.is_empty() {
            return;
        }
        // Each header's position, or for a new one that of the header it is printed
        // after, whether it is new, and its place in this walk; then as printed.
        let mut headers: Vec<(usize, bool, usize)> = Vec::new();
        let mut position = 0;
        for_each_header_below(doc.as_table_mut(), &mut |table| {
            position = table.position().unwrap_or(position);
            headers.push((position, table.position().is_none(), headers.len()));
        });
        headers.sort_by_key(|(position, ..)| *position);
        let added = headers
            .iter()
            .rposition(|(_, new, _)| !new)
            .map_or(0, |last| last + 1);
        let first_added = headers.get(added).map(|(.., walked)| *walked);
        headers.retain(|(_, new, _)| !new);

        self.comments.sort_by_key(|(position, _)| *position);
        let mut above: HashMap<usize, String> = HashMap::new();
        let mut at_end = String::new();
        for (least, comments) in &self.comments {
            let next = headers.partition_point(|(position, ..)| position < least);
            let header = headers
                .get(next)
                .map(|(.., walked)| *walked)
                .or(first_added);
            let place = match header {
                Some(walked) => above.entry(walked).or_default(),
                None => &mut at_end,
            };
            push_comments(place, comments);
        }
        let mut walked = 0;
        for_each_header_below(doc.as_table_mut(), &mut |table| {
            if let Some(comments) = above.get_mut(&walked) {
                put_above(comments, table.decor_mut());
            }
            walked += 1;
        });
        push_comments(&mut at_end, doc.trailing().as_str().unwrap_or_default());
        doc.set_trailing(at_end);
    }
}

/// Collects each table under `item` that has a header in the document, with its
/// position.
fn collect_headers<'t>(item: &'t Item, headers: &mut Vec<(usize, &'t Decor)>) {
    match item {
        Item::Table(table) => collect_table_headers(table, headers),
        Item::ArrayOfTables(records) => {
            for record in records {
                collect_table_headers(record, headers);
            }
        }
        Item::Value(_) | Item::None => {}
    }
}

fn collect_table_headers<'t>(table: &'t Table, headers: &mut Vec<(usize, &'t Decor)>) {
    headers.extend(table.position().map(|position| (position, table.decor())));
    for (_, item) in table {
        collect_headers(item, headers);
    }
}

/// Calls `visit` on `table`, if it prints a header, and on every table below it that
/// does, in the order `toml_edit` comes to them, which is not the one it prints them
/// in.
fn for_each_header(table: &mut Table, visit: &mut impl FnMut(&mut Table)) {
    let prints_header = !(table.is_implicit() && table.get_values().is_empty());
    if prints_header && !table.is_dotted() {
        visit(table);
    }
    for_each_header_below(table, visit);
}

/// [`for_each_header`] without `table` itself.
fn for_each_header_below(table: &mut Table, visit: &mut impl FnMut(&mut Table)) {
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(sub) => for_each_header(sub, visit),
            Item::ArrayOfTables(records) => {
                for record in records.iter_mut() {
                    for_each_header(record, visit);
                }
            }
            Item::Value(_) | Item::None => {}
        }
    }
}

/// Whether `elements` are what an array of tables can hold: at least one, and only
/// maps.
fn are_records(elements: &[Node<TomlLeaf>]) -> bool {
    !elements.is_empty() && elements.iter().all(Node::is_map)
}

/// Gives the headers of `records`, in this order, the positions `free` in ascending
/// order, those past the last sharing it. `pairs` says which records are originals.
/// What stands above one of those but apart from it, blank lines included, stays where
/// it is while the records move.
fn renumber(records: &mut ArrayOfTables, pairs: &[Option<usize>], mut free: Vec<usize>) {
    free.sort_unstable();
    let last = free.last().copied().unwrap_or(0);
    let mut free = free.into_iter();

    let mut above: Vec<(usize, String)> = Vec::new();
    for (record, original) in records.iter().zip(pairs) {
        let (apart, _) = split_at_last_blank_line(prefix(record.decor()));
        above.extend(original.map(|original| (original, apart.to_owned())));
    }
    above.sort_unstable_by_key(|(original, _)| *original);
    let mut above = above.into_iter().map(|(_, apart)| apart);

    for record in records.iter_mut() {
        let (_, about) = split_at_last_blank_line(prefix(record.decor()));
        let prefix = above.next().unwrap_or_else(|| "\n".to_owned()) + about;
        record.decor_mut().set_prefix(prefix);
        for_each_header(record, &mut |table| {
            table.set_position(free.next().unwrap_or(last));
        });
    }
}

/// The comments, blank lines and indentation in front of what `decor` is for.
fn prefix(decor: &Decor) -> &str {
    decor
        .prefix()
        .and_then(|prefix| prefix.as_str())
        .unwrap_or_default()
}

fn is_blank_line(line: &str) -> bool {
    line.ends_with('\n') && line.trim().is_empty()
}

/// `prefix`, the lines above a key or a header, as what stands apart from it, through
/// the last blank line, and the comment directly above it.
fn split_at_last_blank_line(prefix: &str) -> (&str, &str) {
    let mut about = prefix.len();
    for line in prefix.split_inclusive('\n').rev() {
        if is_blank_line(line) {
            break;
        }
        about -= line.len();
    }
    prefix.split_at(about)
}

/// The comments in `prefix`, the lines above a key or a header, that a blank line sets
/// apart from it, without the blank lines below them.
fn set_apart(prefix: &str) -> &str {
    let (apart, _) = split_at_last_blank_line(prefix);
    let comments = apart.trim_end();
    match apart[comments.len()..].find('\n') {
        Some(line_end) if !comments.is_empty() => &apart[..=comments.len() + line_end],
        _ => "",
    }
}

/// Adds `more` below `comments`, a blank line between them.
fn push_comments(comments: &mut String, more: &str) {
    if more.is_empty() {
        return;
    }
    if !comments.is_empty() && !more.split_inclusive('\n').next().is_some_and(is_blank_line) {
        comments.push('\n');
    }
    comments.push_str(more);
}

/// Moves `comments`, if there are any, in front of the prefix of `decor`, a blank
/// line between them.
fn put_above(comments: &mut String, decor: &mut Decor) {
    if comments.is_empty() {
        return;
    }
    let mut above = mem::take(comments);
    match prefix(decor) {
        "" => above.push('\n'),
        prefix => push_comments(&mut above, prefix),
    }
    decor.set_prefix(above);
}

/// Whether `item` already decodes to exactly `node`.
fn item_eq(item: &Item, node: &Node<TomlLeaf>) -> bool {
    Toml::decode(item).ok().as_ref() == Some(node)
}

/// An element of an array, with the text around it that is about it.
struct Element {
    /// What stands before it from the line break before it on, or all of it where
    /// there is none: comments of its own, and its indentation.
    above: String,
    value: Value,
    /// The rest of its line past its comma, which can be a comment.
    after: String,
}

/// `text`, which follows a comma or a bracket, as the rest of that line and what is
/// below it. Without a line break it is all taken for what precedes the next element.
fn split_line(text: &str) -> (&str, &str) {
    text.split_at(text.find('\n').unwrap_or(0))
}

/// `text`, as [`split_line`] gives what is below a line, without that line's end.
fn lines_below(text: &str) -> &str {
    text.strip_prefix('\n').unwrap_or(text)
}

/// `array`'s elements, and the text on the line of its opening bracket and from the
/// line break before its closing one on. A last element with no comma after it has the
/// text after it as one with a comma has.
fn split_array(array: &Array) -> (String, Vec<Element>, String) {
    let mut opening = String::new();
    let mut elements: Vec<Element> = Vec::with_capacity(array.len());
    let mut end_line = |elements: &mut Vec<Element>, line: &str| match elements.last_mut() {
        Some(last) => last.after.push_str(line),
        None => opening.push_str(line),
    };
    for value in array.iter() {
        let (line, above) = split_line(prefix(value.decor()));
        end_line(&mut elements, line);
        elements.push(Element {
            above: above.to_owned(),
            value: value.clone(),
            after: String::new(),
        });
    }
    let mut end = String::new();
    if let Some(last) = elements.last_mut().filter(|_| !array.trailing_comma()) {
        let decor = last.value.decor_mut();
        end.push_str(
            decor
                .suffix()
                .and_then(|text| text.as_str())
                .unwrap_or_default(),
        );
        decor.set_suffix("");
    }
    end.push_str(array.trailing().as_str().unwrap_or_default());
    let (line, closing) = split_line(&end);
    end_line(&mut elements, line);
    (opening, elements, closing.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{merged, within_a_minute};

    /// The reconciled result expressed directly as a TOML document.
    fn result(toml: &str) -> Node<TomlLeaf> {
        Toml::parse(toml.as_bytes()).unwrap()
    }

    /// `text` written as a run writes it, through `Toml::serialize`: unchanged when
    /// it already reads as `result`, else edited and read back.
    fn apply(text: &str, result: &Node<TomlLeaf>) -> Result<String, Error> {
        apply_by(&["name", "id", "n"], text, result)
    }

    /// [`apply`] with each of `merge_keys` a `--merge-key`.
    fn apply_by(merge_keys: &[&str], text: &str, result: &Node<TomlLeaf>) -> Result<String, Error> {
        let target = Toml::parse(text.as_bytes()).unwrap();
        // All of TARGET is managed, so that the merge comes to `result`.
        let (merged, pairing) = merged(&target, result, Some(&target), merge_keys, ".");
        assert_eq!(merged, *result);
        let written = Toml::serialize(result, &target, text.as_bytes(), &(), &pairing)?;
        Ok(String::from_utf8(written).unwrap())
    }

    #[test]
    fn no_change_is_byte_identical() {
        let text = "# header\na = 1  # inline\n\n[b]\nc = 2\n";
        assert_eq!(apply(text, &result(text)).unwrap(), text);
    }

    #[test]
    fn edits_inside_dotted_and_implicit_tables_keep_their_form() {
        let text = "app = true\na.b = 1\na.c = 2\n\n[x.y]\nz = 1\n";
        let out = apply(
            text,
            &result("app = true\na.b = 1\na.c = 3\n\n[x.y]\nz = 1\n"),
        )
        .unwrap();
        assert_eq!(out, "app = true\na.b = 1\na.c = 3\n\n[x.y]\nz = 1\n");
    }

    #[test]
    fn changes_scalar_preserving_inline_comment() {
        let out = apply("a = 1  # keep\nb = 2\n", &result("a = 9\nb = 2\n")).unwrap();
        assert_eq!(out, "a = 9  # keep\nb = 2\n");
    }

    #[test]
    fn changes_nested_scalar_preserving_comments() {
        let text = "# top\n[db]\nhost = \"localhost\"\nport = 5432  # default\n";
        let out = apply(text, &result("[db]\nhost = \"localhost\"\nport = 5433\n")).unwrap();
        assert_eq!(
            out,
            "# top\n[db]\nhost = \"localhost\"\nport = 5433  # default\n"
        );
    }

    #[test]
    fn removes_key_with_its_inline_comment() {
        let out = apply("a = 1\nb = 2  # bye\nc = 3\n", &result("a = 1\nc = 3\n")).unwrap();
        assert_eq!(out, "a = 1\nc = 3\n");
    }

    #[test]
    fn adds_key_after_existing() {
        let out = apply("a = 1  # c\n", &result("a = 1\nb = 2\n")).unwrap();
        assert_eq!(out, "a = 1  # c\nb = 2\n");
    }

    #[test]
    fn a_changed_array_keeps_its_layout() {
        for (text, wanted) in [
            ("a = [80, 443]  # c\n", "a = [80, 443, 8080]  # c\n"),
            ("a = [80, 443]\n", "a = [443]\n"),
            ("a = [80,443,0x1F]\n", "a = [80,0x1F,8080]\n"),
            ("a = [ 80, 443 ]\n", "a = [ 443, 80 ]\n"),
            ("a = [ 80, 443 ]\n", "a = [ 8080, 80 ]\n"),
            ("a = [80,]\n", "a = [80, 443,]\n"),
            ("a = [ ]\n", "a = [80, 443]\n"),
            ("a = [80,]\n", "a = []\n"),
            (
                "a = [\n  80, 443,\n  8080\n]\n",
                "a = [\n  80, 443,\n  8080,\n  1\n]\n",
            ),
            (
                "a = [ 80,\n      443 ]\n",
                "a = [ 80,\n      443,\n      8080 ]\n",
            ),
            ("a = [[1], [2]]\n", "a = [[1], [2, 3]]\n"),
        ] {
            comes_to(text, wanted);
        }
    }

    const PORTS: &str = concat!(
        "ports = [ # all\n  # web\n  80, # http\n  443,\n\n  # -- apps --\n\n",
        "  # tomcat\n  8080, # alt\n\n  # more to come\n] # end\n",
    );

    #[test]
    fn the_comments_in_an_array_stay_with_its_elements() {
        for (from, to) in [
            ("  # web\n  80, # http\n", ""),
            ("  443,\n", ""),
            ("  443,\n", "  443,\n  1,\n"),
            ("  # web\n", "  1,\n  # web\n"),
            ("  # tomcat\n  8080, # alt\n\n", ""),
            ("\n  # more to come\n", "  1,\n\n  # more to come\n"),
        ] {
            comes_to(PORTS, &PORTS.replacen(from, to, 1));
        }
        comes_to(
            "a = [\n  1, # one\n  # b\n  2 # two\n]\n",
            "a = [\n  # b\n  2, # two\n  1, # one\n  3\n]\n",
        );
        comes_to(
            "a = [ # é\n  \"ü\", # 😀\n\n  # ß\n\n  \"b\", # b\n]\n",
            "a = [ # é\n  \"ü\", # 😀\n  \"c\",\n\n  # ß\n]\n",
        );
        comes_to("a = [ # none yet\n]\n", "a = [ # none yet\n  1\n]\n");
        comes_to("a = [\n]\n", "a = [\n  1,\n  2\n]\n");
        comes_to(
            "  a = [\n    # none yet\n\n  ]\n",
            "  a = [\n    # none yet\n\n    1\n  ]\n",
        );
        comes_to("a = [1 # c\n]\n", "a = [1, # c\n2\n]\n");
        comes_to("a = [1 # c\n  , 2]\n", "a = [1 # c\n  , 2, 3]\n");
        comes_to("a = [1, 2 # c\n]\n", "a = [2 # c\n]\n");
        comes_to("a = [\n  1, 2, # c\n  3]\n", "a = [\n  1, 2 # c\n]\n");
        comes_to(
            "a = [\n  1, 2, # c\n  3, 4, 5, # d\n]\n",
            "a = [\n  2, # c\n  5, # d\n]\n",
        );
        // Of equal ones the first stays the first, each with what is its own.
        comes_to(
            "a = [\n  0x10, # 1\n  2,\n  16, # 3\n]\n",
            "a = [\n  2,\n  0x10, # 1\n]\n",
        );
        let repeats = "a = [\n  1, # 1\n  2, # 2\n  1, # 3\n]\n";
        comes_to(repeats, &repeats.replace("  2, # 2\n", "  3,\n"));
        comes_to(repeats, &repeats.replace("  2, # 2\n", ""));
        comes_to(repeats, &repeats.replace("  1, # 3\n", ""));
        assert_eq!(
            apply("a = [\r\n  1, # c\r\n]\r\n", &result("a = [1, 2]\n")).unwrap(),
            "a = [\r\n  1, # c\r\n  2,\r\n]\r\n"
        );
    }

    #[test]
    fn an_inline_table_is_edited_key_by_key() {
        for (text, wanted) in [
            ("t = {a=1,b.c = 2} # c\n", "t = {a=1,b.c = 3} # c\n"),
            ("t = {a=1,b = 0x2}\n", "t = { b = 0x2 }\n"),
            ("t = {a=1}\n", "t = { a = 1, n = { x = 2 } }\n"),
            ("t = {a.b=1}\n", "t = { a = {} }\n"),
            ("t = {a = [1, # c\n2]}\n", "t = {a = [1, # c\n2,\n3]}\n"),
        ] {
            comes_to(text, wanted);
        }
        comes_to(
            "s = [\n  {n = \"a\", v=1}, # A\n  {n = \"b\", v=2}, # B\n]\n",
            "s = [\n  {n = \"b\", v=3}, # B\n  { n = \"c\" },\n]\n",
        );
    }

    #[test]
    fn a_no_op_on_a_mixed_file_is_byte_identical() {
        for text in ["# hdr\na = 1\r\nb = 2\r\n", "# hdr\r\na = 1\nb = 2\n"] {
            assert_eq!(apply(text, &result("a = 1\nb = 2\n")).unwrap(), text);
        }
    }

    #[test]
    fn keeps_a_crlf_files_line_endings() {
        let text = "# top\r\na = 1  # keep\r\n\r\n[t]\r\nx = 1\r\n";
        assert_eq!(apply(text, &result(text)).unwrap(), text);
        let out = apply(text, &result("a = 2\nb = 3\n[t]\nx = 1\ny = 2\n")).unwrap();
        assert_eq!(
            out,
            "# top\r\na = 2  # keep\r\nb = 3\r\n\r\n[t]\r\nx = 1\r\ny = 2\r\n"
        );
        let out = apply("a = 1\r\n", &result("a = 1\n[t]\nx = 1\n")).unwrap();
        assert_eq!(out, "a = 1\r\n\r\n[t]\r\nx = 1\r\n");
    }

    #[test]
    fn a_mixed_file_takes_the_line_ending_most_lines_have() {
        let out = apply("# hdr\r\na = 1\nb = 2\n", &result("a = 1\nb = 2\nc = 3\n")).unwrap();
        assert_eq!(out, "# hdr\na = 1\nb = 2\nc = 3\n");
        let out = apply(
            "# hdr\na = 1\r\nb = 2\r\n",
            &result("a = 1\nb = 2\nc = 3\n"),
        )
        .unwrap();
        assert_eq!(out, "# hdr\r\na = 1\r\nb = 2\r\nc = 3\r\n");
    }

    #[test]
    fn a_crlf_inside_a_multi_line_string_is_not_doubled() {
        let text = "s = \"\"\"a\r\nb\"\"\"\r\nn = 1\r\n";
        let out = apply(text, &result("s = \"a\\nb\"\nn = 2\n")).unwrap();
        assert_eq!(out, "s = \"\"\"a\r\nb\"\"\"\r\nn = 2\r\n");
    }

    #[test]
    fn removed_keys_take_their_comments_with_them() {
        let text = concat!(
            "# header\n\n# above a\na = 1  # inline a\n# above b\nb = 2  # inline b\nc = 3\n",
            "d.e = 4  # dotted\nd.f = 5\n\n# above sec\n[sec]  # sec header\nx = 1\n\n",
            "[keep]\n# above y\ny = 2  # inline y\nz = 3\n\n# above aot\n[[aot]]\nn = 1\n\n",
            "[[aot]]\nn = 2\n\n[last]\nq = 1\n",
        );
        let out = apply(
            text,
            &result("a = 1\nc = 3\nd.f = 5\n[keep]\nz = 3\n[last]\nq = 1\n"),
        )
        .unwrap();
        assert_eq!(
            out,
            "# header\n\n# above a\na = 1  # inline a\nc = 3\nd.f = 5\n\n[keep]\nz = 3\n\n[last]\nq = 1\n"
        );
    }

    /// `text` edited to read as `wanted`, which must also be the text it comes to.
    fn comes_to(text: &str, wanted: &str) {
        assert_eq!(
            apply(text, &result(wanted)).unwrap(),
            wanted,
            "from {text:?}"
        );
    }

    #[test]
    fn a_comment_set_apart_from_a_removed_key_goes_to_the_next_line() {
        comes_to(
            "# file\n# header\n\na = 1\nb = 2\n",
            "# file\n# header\n\nb = 2\n",
        );
        comes_to(
            "x = 0\n\n# apart\n\n# about a\na = 1\n\n# about b\nb = 2\n",
            "x = 0\n\n# apart\n\n# about b\nb = 2\n",
        );
        comes_to(
            "# one\n\na = 1\n# two\n\nb = 2\nc = 3\n",
            "# one\n\n# two\n\nc = 3\n",
        );
        comes_to(
            "# one\n\nd.a = 1\n# two\n\n# about b\nd.b = 2\nc = 3\n",
            "# one\n\n# two\n\nc = 3\n",
        );
        comes_to(
            "[t]\n  # apart\n  \n  a = 1\n  b = 2\n",
            "[t]\n  # apart\n\n  b = 2\n",
        );
        comes_to("x = 0\n\na = 1\nb = 2\n", "x = 0\nb = 2\n");
        assert_eq!(
            apply("# file\r\n\r\na = 1\r\nb = 2\r\n", &result("b = 2\n")).unwrap(),
            "# file\r\n\r\nb = 2\r\n"
        );
    }

    #[test]
    fn a_comment_set_apart_from_a_last_key_goes_to_what_follows_the_table() {
        comes_to("# file\n\na = 1\n", "# file\n");
        comes_to("# file\n\na = 1\n# end\n", "# file\n\n# end\n");
        comes_to("# file\n\na = 1\n", "# file\n\nnew = 1\n");
        comes_to(
            "[t]\nx = 0\n\n# apart\n\na = 1\n\n# about u\n[u]\ny = 1\n",
            "[t]\nx = 0\n\n# apart\n\n# about u\n[u]\ny = 1\n",
        );
    }

    #[test]
    fn a_comment_set_apart_from_a_removed_table_goes_to_the_next_header() {
        let text = concat!(
            "[a]\nx = 1\n# off = 2\n\n# -- b --\n\n# about b\n[b]\n# in b\n\ny = 1\n\n",
            "# about b.c\n\n[b.c]\nz = 1\n\n[d]\nw = 1\n\n# -- more b --\n\n[b.e]\nv = 1\n",
        );
        comes_to(
            text,
            "[a]\nx = 1\n# off = 2\n\n# -- b --\n\n[d]\nw = 1\n\n# -- more b --\n",
        );
        comes_to(
            text,
            concat!(
                "[a]\nx = 1\n# off = 2\n\n# -- b --\n\n[d]\nw = 1\n\n# -- more b --\n\n",
                "[new]\nu = 1\n",
            ),
        );
        comes_to("# file\n\n[old]\nx = 1\n", "# file\n\n[new]\ny = 1\n");
    }

    // A dotted table has no header for a comment to stand above.
    #[test]
    fn a_comment_set_apart_from_a_removed_table_is_not_left_to_a_dotted_one() {
        comes_to(
            "[t]\nd.x = 1\n\n# apart\n\n[gone]\ny = 1\n",
            "[t]\nd.x = 1\n\n# apart\n",
        );
    }

    #[test]
    fn a_table_replaced_by_a_value_keeps_the_comments_about_it() {
        comes_to(
            "y = 1\n\n# apart\n\n# about x\n[x]  # why\nz = 1\n\n[t]\n",
            "y = 1\n# about x\nx = 5  # why\n\n# apart\n\n[t]\n",
        );
    }

    const SERVERS: &str = concat!(
        "# file\n\n# about a\n[[server]]\nname = \"a\"  # main\nport = 1\n\n",
        "# about b\n[[server]]  # spare\nname = \"b\"\nport = 2\n",
        "[server.tls]  # b's\non = true\n\n# -- other --\n\n[other]\nx = 1\n",
    );

    #[test]
    fn a_changed_record_is_edited_and_the_others_keep_their_text() {
        for (from, to) in [
            ("port = 1\n", "port = 9\nnew = true\n"),
            ("port = 2\n", ""),
            ("on = true\n", "on = false\n"),
            ("on = true\n", "on = true\n\n[server.tls.new]\nk = 1\n"),
        ] {
            comes_to(SERVERS, &SERVERS.replacen(from, to, 1));
        }
    }

    #[test]
    fn a_new_record_goes_after_the_one_before_it() {
        let c = "[[server]]\nname = \"c\"\n\n[server.tls]\non = false\n\n";
        for before in ["# about a\n", "# about b\n", "# -- other --\n"] {
            comes_to(
                SERVERS,
                &SERVERS.replacen(before, &format!("{c}{before}"), 1),
            );
        }
    }

    #[test]
    fn a_removed_record_goes_with_the_comments_about_it() {
        let b = SERVERS.find("# about b").unwrap();
        let (a, other) = (
            SERVERS.find("# about a").unwrap(),
            SERVERS.find("# -- other").unwrap(),
        );
        comes_to(SERVERS, &[&SERVERS[..a], &SERVERS[b..]].concat());
        comes_to(SERVERS, &[&SERVERS[..b], &SERVERS[other..]].concat());
        comes_to(SERVERS, &[&SERVERS[..a], &SERVERS[other..]].concat());
        comes_to(
            SERVERS,
            &[
                &SERVERS[..a],
                "[[server]]\nname = \"c\"\nport = 2\n\n",
                &SERVERS[other..],
            ]
            .concat(),
        );
        assert_eq!(
            apply(SERVERS, &result("server = []\n[other]\nx = 1\n")).unwrap(),
            "server = []\n# file\n\n# -- other --\n\n[other]\nx = 1\n"
        );
    }

    #[test]
    fn new_records_take_the_places_of_removed_ones() {
        let text = "[[r]]\nn = \"a\"\n\n[k]\n\n[[r]]\nn = \"b\"\n\n[l]\n";
        comes_to(text, &text.replace("\"b\"", "\"c\""));
        comes_to(
            text,
            &text.replace("\"a\"", "\"c\"").replace("\"b\"", "\"d\""),
        );
    }

    #[test]
    fn records_in_another_order_move_with_the_comments_about_them() {
        let (a, b) = (
            SERVERS.find("# about a").unwrap(),
            SERVERS.find("# about b").unwrap(),
        );
        let other = SERVERS.find("# -- other").unwrap();
        comes_to(
            SERVERS,
            &[
                &SERVERS[..a],
                &SERVERS[b..other],
                &SERVERS[a..b],
                &SERVERS[other..],
            ]
            .concat(),
        );
        // `[k]` keeps its place between the two, and each record what is its own.
        assert_eq!(
            apply(
                "[[r]]\nid = 1\n# 1's\n[r.x]\n\n[k]\n\n[[r]]\nid = 2\n",
                &result("[[r]]\nid = 2\n[[r]]\nid = 1\n[r.x]\n[k]\n")
            )
            .unwrap(),
            "[[r]]\nid = 2\n\n[[r]]\nid = 1\n\n[k]\n# 1's\n[r.x]\n"
        );
    }

    #[test]
    fn nested_records_are_edited_in_place() {
        let text = concat!(
            "[[a.b]]\nid = 1\n# about x\n[[a.b.r]]\nn = \"x\"  # x\nv = 1\n\n[[a.b.r]]\nn = \"y\"\n\n",
            "[a.k]  # k\n\n[[a.b]]\nid = 2  # two\n",
        );
        comes_to(text, &text.replacen("v = 1\n", "v = 2\n", 1));
        comes_to(
            text,
            &text.replacen("[a.k]", "[[a.b.r]]\nn = \"z\"\n\n[a.k]", 1),
        );
        comes_to(
            text,
            &text.replacen("# about x\n[[a.b.r]]\nn = \"x\"  # x\nv = 1\n", "", 1),
        );
    }

    #[test]
    fn a_changed_record_is_told_by_its_merge_key_alone() {
        // Of two values that change places, one is a record's name.
        let text = "[[r]]\nimage = \"x\"  # a's\nname = \"a\"\n\n[[r]]\nimage = \"y\"  # b's\nname = \"b\"\n";
        let swapped = "[[r]]\nimage = \"y\"  # a's\nname = \"a\"\n\n[[r]]\nimage = \"x\"  # b's\nname = \"b\"\n";
        comes_to(text, swapped);
        comes_to(text, &swapped[..swapped.find("\n[[r]]").unwrap()]);
        let inline = "r = [\n  {i = 1, n = \"a\"}, # a\n  {i = 2, n = \"b\"}, # b\n]\n";
        comes_to(
            inline,
            "r = [\n  {i = 2, n = \"a\"}, # a\n  {i = 1, n = \"b\"}, # b\n]\n",
        );
        // Without a key, or with one two of the result's share, nothing says which.
        let anew = "[[r]]\nimage = \"y\"\nname = \"a\"\n\n[[r]]\nimage = \"x\"\nname = \"b\"\n";
        assert_eq!(apply_by(&[], text, &result(anew)).unwrap(), anew);
        let twice = "[[r]]\nn = \"a\"  # 1\nv = 1\n\n[[r]]\nn = \"a\"  # 2\nv = 2\n";
        comes_to(
            twice,
            "[[r]]\nn = \"a\"  # 1\nv = 1\n\n[[r]]\nn = \"a\"\nv = 3\n",
        );
        // The merge makes one record under a key of the first TARGET holds.
        comes_to(twice, "[[r]]\nn = \"a\"  # 1\nv = 3\n");
        comes_to(twice, "[[r]]\nn = \"a\"  # 1\nv = 2\n");
        assert_eq!(
            apply_by(
                &[],
                "r = [\n  {i = 1}, # a\n  [1], # b\n  \"c\", # c\n]\n",
                &result("r = [{i = 2}, [2], \"d\"]\n")
            )
            .unwrap(),
            "r = [\n  { i = 2 },\n  [2],\n  \"d\",\n]\n"
        );
    }

    #[test]
    fn a_scoped_merge_key_reaches_a_list_inside_a_record() {
        let text = "[[a.r]]\nn = 1\n[[a.r.s]]\nk = 1\nv = 1  # v\n\n[b.t]\nl = [{k = 1, v = 1}]\n";
        let changed = text.replace("v = 1", "v = 2");
        let apply = |keys: &[&str]| apply_by(keys, text, &result(&changed)).unwrap();
        assert_eq!(apply(&["a.r=n", "s=k", "b.t.l=k"]), changed);
        assert_eq!(
            apply(&["a.r=n", "a.r.s=k", "l=k"]),
            "[[a.r]]\nn = 1\n\n[[a.r.s]]\nk = 1\nv = 2\n\n[b.t]\nl = [{ k = 1, v = 2 }]\n"
        );
    }

    #[test]
    fn what_an_array_of_tables_cannot_hold_is_written_inline() {
        assert_eq!(
            apply("[[r]]\nx = 1\n\n[t]\n", &result("r = [{x = 1}, 2]\n[t]\n")).unwrap(),
            "r = [{ x = 1 }, 2]\n\n[t]\n"
        );
        comes_to("r = [{x = 1}]  # c\n", "r = [{x = 1}, { x = 2 }]  # c\n");
    }

    #[test]
    fn refuses_non_table_root() {
        let refusal = apply("a = 1\n", &Node::Leaf(TomlLeaf::Int(1))).unwrap_err();
        assert_eq!(
            refusal.to_string(),
            "cannot safely edit this TOML: the result is not a table; aborting rather \
             than risk corrupting the file"
        );
    }

    // ----- scaling -----

    /// Keys in the scaling test's table: large enough that a step quadratic in
    /// it outlasts [`within_a_minute`] in a debug build, small enough that the
    /// work finishes there in seconds.
    const SCALE: usize = 100_000;

    // Half the keys leave the table, so removing them one at a time would shift
    // the other half down once per key.
    #[test]
    fn removing_half_of_a_long_table_scales() {
        let table = |step: usize| -> String {
            (0..SCALE)
                .step_by(step)
                .map(|i| format!("k{i} = {i}  # c\n"))
                .collect()
        };
        let text = table(1);
        let half = result(&table(2));
        let out = within_a_minute(move || apply(&text, &half));
        assert_eq!(out.unwrap(), table(2));
    }

    // Every record is changed, so each has to be found among all of them.
    #[test]
    fn changing_every_record_of_a_long_array_scales() {
        let records = |v: usize| -> String {
            (0..SCALE / 5)
                .map(|i| format!("[[r]]\nid = \"{i}\"  # c\nv = {v}\n"))
                .collect()
        };
        let (text, changed) = (records(1), records(2));
        let wanted = result(&changed);
        let out = within_a_minute(move || apply(&text, &wanted));
        assert_eq!(out.unwrap(), changed);
    }
}
