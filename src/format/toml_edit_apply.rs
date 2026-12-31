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

use std::collections::HashMap;
use std::mem;

use indexmap::IndexMap;
use toml_edit::{Decor, DocumentMut, Item, Table};

use super::toml::{node_to_value, Toml, TomlLeaf};
use super::{mostly_crlf, Format};
use crate::error::{Error, Refusal};
use crate::value::Node;

/// Apply `result` onto the original TOML `text`, preserving comments/formatting
/// on untouched regions. Returns `Err(Error::UnsafeEdit)` (caller must not write)
/// when the document can't be edited; the caller checks that the edited text
/// reads back as `result`.
pub(super) fn edit(text: &str, result: &Node<TomlLeaf>) -> Result<String, Error> {
    let rmap = result
        .as_map()
        .ok_or_else(|| refuse("the result is not a table"))?;
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|_| refuse("the target no longer parses"))?;

    let mut editor = Editor::default();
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
#[derive(Default)]
struct Editor {
    /// Comments for the next header, each with the least position (`toml_edit`'s
    /// count of the document's headers) that header can have.
    comments: Vec<(usize, String)>,
}

impl Editor {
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
                (item, _) => self.leave_comments(key.leaf_decor(), item, comments),
            }
        }
        table.retain(|key, _| desired.contains_key(key));
        for (key, node) in desired {
            let kept = match table.get(key) {
                Some(Item::Table(_)) => node.is_map(),
                Some(item) => item_eq(item, node),
                None => false,
            };
            if !kept {
                set_or_insert(table, key, node, comments);
            }
        }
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
            _ => {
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
        for_each_header(doc.as_table_mut(), &mut |table| {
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
        for_each_header(doc.as_table_mut(), &mut |table| {
            if let Some(comments) = above.get_mut(&walked) {
                put_above(comments, table.decor_mut());
            }
            walked += 1;
        });
        push_comments(&mut at_end, doc.trailing().as_str().unwrap_or_default());
        doc.set_trailing(at_end);
    }
}

/// Each table under `item` that has a header in the document, with its position.
fn collect_headers<'t>(item: &'t Item, headers: &mut Vec<(usize, &'t Decor)>) {
    let tables: Vec<&Table> = match item {
        Item::Table(table) => vec![table],
        Item::ArrayOfTables(records) => records.iter().collect(),
        Item::Value(_) | Item::None => return,
    };
    for table in tables {
        headers.extend(table.position().map(|position| (position, table.decor())));
        for (_, item) in table.iter() {
            collect_headers(item, headers);
        }
    }
}

/// Calls `visit` on every table below `table` that prints a header, in the order
/// `toml_edit` comes to them, which is not the one it prints them in.
fn for_each_header(table: &mut Table, visit: &mut impl FnMut(&mut Table)) {
    let mut below = |table: &mut Table| {
        let prints_header = !(table.is_implicit() && table.get_values().is_empty());
        if prints_header && !table.is_dotted() {
            visit(table);
        }
        for_each_header(table, visit);
    };
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(sub) => below(sub),
            Item::ArrayOfTables(records) => records.iter_mut().for_each(&mut below),
            Item::Value(_) | Item::None => {}
        }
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

/// What of `prefix`, the lines above a key or a header, is not about it: through the
/// last comment that has a blank line between it and the key.
fn set_apart(prefix: &str) -> &str {
    let mut end = prefix.len();
    let mut blank_below = false;
    for line in prefix.split_inclusive('\n').rev() {
        if line.trim().is_empty() {
            blank_below |= is_blank_line(line);
        } else if blank_below {
            return &prefix[..end];
        }
        end -= line.len();
    }
    ""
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

/// Set `key` to `node`, preserving the existing value's decor (leading whitespace
/// and any inline comment) when the slot already holds a scalar/array/inline
/// value. New keys -- and replacements of a `[section]` table, which keep the comments
/// about its header -- are inserted canonically, a new line below `comments`, if there
/// are any.
fn set_or_insert(table: &mut Table, key: &str, node: &Node<TomlLeaf>, comments: &mut String) {
    if let Some(Item::Value(old)) = table.get_mut(key) {
        let mut new_value = node_to_value(node);
        *new_value.decor_mut() = old.decor().clone();
        *old = new_value;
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
    let above = prefix(&header);
    let about = above[set_apart(above).len()..]
        .trim_start_matches(['\r', '\n'])
        .to_owned();
    table.insert(key, item);
    let mut key = table.key_mut(key).expect("the key just inserted");
    key.leaf_decor_mut().set_prefix(about);
    put_above(comments, key.leaf_decor_mut());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reconcile::Pairing;
    use crate::test_support::within_a_minute;

    /// The reconciled result expressed directly as a TOML document.
    fn result(toml: &str) -> Node<TomlLeaf> {
        Toml::parse(toml.as_bytes()).unwrap()
    }

    /// `text` written as a run writes it, through `Toml::serialize`: unchanged when
    /// it already reads as `result`, else edited and read back.
    fn apply(text: &str, result: &Node<TomlLeaf>) -> Result<String, Error> {
        let target = Toml::parse(text.as_bytes()).unwrap();
        let pairing = Pairing::default();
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
    fn changes_array_atomically() {
        let out = apply(
            "ports = [80, 443]  # http(s)\n",
            &result("ports = [80, 443, 8080]\n"),
        )
        .unwrap();
        assert_eq!(out, "ports = [80, 443, 8080]  # http(s)\n");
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
            "[t]\nd.x = 1\n\n# apart\n\n[gone]\n",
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
}
