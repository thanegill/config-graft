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

use indexmap::IndexMap;
use toml_edit::{DocumentMut, Item, Table};

use super::toml::{node_to_value, Toml, TomlLeaf};
use super::{mostly_crlf, Format};
use crate::error::{Error, Refusal};
use crate::value::Node;

/// Apply `result` onto the original TOML `text`, which parsed to `target`,
/// preserving comments/formatting on untouched regions. Returns
/// `Err(Error::UnsafeEdit)` (caller must not write) when the document can't be
/// edited; the caller checks that the edited text reads back as `result`.
pub(super) fn edit(
    text: &str,
    target: &Node<TomlLeaf>,
    result: &Node<TomlLeaf>,
) -> Result<String, Error> {
    let rmap = result
        .as_map()
        .ok_or_else(|| refuse("the result is not a table"))?;
    if target == result {
        return Ok(text.to_string());
    }
    let mut doc = text
        .parse::<DocumentMut>()
        .map_err(|_| refuse("the target no longer parses"))?;

    merge_table(doc.as_table_mut(), rmap);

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

/// Reconcile one TOML table toward `desired`, mutating it in place. Recurses into
/// sub-tables present on both sides so their inner comments survive. A sub-table
/// the result empties is made explicit: a dotted or implicit table with no
/// entries prints as nothing.
fn merge_table(table: &mut Table, desired: &IndexMap<String, Node<TomlLeaf>>) {
    // Removed keys: drop the whole entry (toml_edit removes its decor with it).
    table.retain(|k, _| desired.contains_key(k));

    for (k, node) in desired {
        // Existing sub-table + desired map: recurse to preserve inner formatting.
        if let (Some(Item::Table(sub)), Node::Map(m)) = (table.get_mut(k), node) {
            merge_table(sub, m);
            if sub.is_empty() {
                sub.set_implicit(false);
                sub.set_dotted(false);
            }
            continue;
        }
        // Unchanged: leave the item (and all of its decor) untouched.
        if table.get(k).is_some_and(|item| item_eq(item, node)) {
            continue;
        }
        set_or_insert(table, k, node);
    }
}

/// Whether `item` already decodes to exactly `node`.
fn item_eq(item: &Item, node: &Node<TomlLeaf>) -> bool {
    Toml::decode(item).ok().as_ref() == Some(node)
}

/// Set `key` to `node`, preserving the existing value's decor (leading whitespace
/// and any inline comment) when the slot already holds a scalar/array/inline
/// value. New keys -- and replacements of a `[section]` table -- are inserted
/// canonically.
fn set_or_insert(table: &mut Table, key: &str, node: &Node<TomlLeaf>) {
    if let Some(Item::Value(old)) = table.get_mut(key) {
        let mut new_value = node_to_value(node);
        *new_value.decor_mut() = old.decor().clone();
        *old = new_value;
        return;
    }
    table.insert(key, Toml::encode(node));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{EditsInPlace, Written};
    use crate::test_support::within_a_minute;

    /// The reconciled result expressed directly as a TOML document.
    fn result(toml: &str) -> Node<TomlLeaf> {
        Toml::parse(toml.as_bytes()).unwrap()
    }

    /// `text` edited to read as `result`, as a run's write would edit it: the
    /// editor, then the read-back check every edit must pass.
    fn apply(text: &str, result: &Node<TomlLeaf>) -> Result<String, Error> {
        let target =
            Toml::parse(text.as_bytes()).map_err(|_| refuse("the target no longer parses"))?;
        let out = edit(text, &target, result)?;
        Toml::reads_back(&out, result, Written::InPlace).map_err(|refusal| Error::UnsafeEdit {
            kind: Toml::KIND,
            refusal,
        })?;
        Ok(out)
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
