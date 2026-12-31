//! How values and the `--diff` listing look, as opposed to what a run computes or
//! writes to disk. Warnings render in `warning`, errors in `error`.
//!
//! Three format-agnostic primitives -- `quote` (a JSON-escaped string),
//! `render_f64` (a float as JSON spells it, or as TOML spells NaN and the
//! infinities) and `write_separated` (a `Display`-based join) -- then
//! `escape_debug`, for a selector field and a parser's message, `show_path`, for a
//! file name in any message, and
//! [`DiagnosticPath::render`], the paths that warnings and refusals name; and the
//! two renderings of a whole [`Node`]: its `Display` (the compact single-line
//! token) and [`Node::diff`], the leaf-level `+`/`-`/`~` listing behind `--diff`.
//! Each format's leaf `Display` lives with that format's codec and uses the
//! primitives from here.
//!
//! This output is asserted byte-for-byte by the test suite, so it is deliberately
//! all in one file: `value` is the model the engine computes over, and `format` is
//! what reaches disk. Neither of those decides how anything looks.

use std::fmt::{self, Write as _};
use std::path::Path;

use indexmap::IndexMap;
use json_syntax::Print;

use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Step};

/// JSON-escape and quote a string, for `--diff` and the leaf `Display` impls.
pub fn quote(s: &str) -> String {
    json_syntax::Value::String(s.into())
        .compact_print()
        .to_string()
}

/// A float as JSON renders it: the shortest form that round-trips, via `ryu`, with
/// serde_json's `+` on a positive exponent (the tests below check it against
/// serde_json's own output). JSON never passes a non-finite value here and YAML
/// spells its own (`.inf`, `.nan`), so only TOML and plist do; those render as
/// `inf`, `-inf`, `nan` and `-nan`, as TOML spells them, rather than JSON's `null`.
/// The sign of a NaN is shown because a TOML or binary plist write keeps it, though
/// no comparison tells two NaNs apart; an XML plist writes every NaN as `NaN`, so
/// there `-nan` names the value the run holds rather than what lands on disk. YAML
/// builds its on-disk spelling from this one, so its `+` on an exponent is
/// load-bearing there: a YAML 1.1 reader needs it.
///
/// Hand-rolling this from Rust's `{:?}` is what the shortest round-tripping form
/// tempts you into, and it is wrong: `{:?}` picks decimal-versus-exponent at
/// different thresholds than JSON writers do, in more than one range.
pub fn render_f64(f: f64) -> String {
    if f.is_nan() {
        return if f.is_sign_negative() { "-nan" } else { "nan" }.to_string();
    }
    if f.is_infinite() {
        return if f.is_sign_positive() { "inf" } else { "-inf" }.to_string();
    }
    let mut buffer = ryu::Buffer::new();
    let rendered = buffer.format_finite(f);
    match rendered.split_once('e') {
        Some((mantissa, exponent)) if !exponent.starts_with('-') => {
            format!("{mantissa}e+{exponent}")
        }
        _ => rendered.to_string(),
    }
}

/// Write `items` into `f` separated by `sep`, each shown as `display` maps it:
/// what `[String]::join` does, for items that are never materialized as strings.
/// std has no `Display`-based join, and collecting a `Vec<String>` to reach the
/// one on slices is the allocation these renderers exist to avoid.
///
/// `display` returns what an item looks like rather than writing it, so every
/// `write!` and the separator itself stay in here. An item that is not already a
/// `Display` value -- a map entry, a name beside a digest -- becomes one with
/// `fmt::from_fn`, which allocates nothing either.
pub fn write_separated<T, D: std::fmt::Display>(
    f: &mut std::fmt::Formatter<'_>,
    items: impl IntoIterator<Item = T>,
    sep: &str,
    mut display: impl FnMut(T) -> D,
) -> std::fmt::Result {
    let mut items = items.into_iter();
    let Some(first) = items.next() else {
        return Ok(());
    };
    write!(f, "{}", display(first))?;
    items.try_for_each(|item| write!(f, "{sep}{}", display(item)))
}

/// `text` as Rust's `str::escape_debug` writes it, so rendering a selector field or
/// a parser's message cannot write to the reader's terminal: a control, format,
/// unassigned or private-use character, and any space but U+0020, becomes
/// `\u{1b}`, and `"`, `\`, `'`, tab, newline and carriage return become `\"`,
/// `\\`, `\'`, `\t`, `\n` and `\r`. Only *rendering* escapes: a field stays the
/// real one, or a path built for display could no longer be looked up.
pub(crate) fn escape_debug(text: &str) -> String {
    text.escape_debug().to_string()
}

/// `path` for a message, with each character that could write to the reader's terminal
/// or start a line of its own escaped as [`escape_debug`] escapes it. A quote, a
/// backslash, a space of any width, or a joiner, which emoji and Persian names hold,
/// is part of an ordinary name and stays.
pub(crate) fn show_path(path: &Path) -> impl fmt::Display + '_ {
    let ends_line = |c| matches!(c, '\u{2028}' | '\u{2029}');
    fmt::from_fn(move |f| {
        for c in path.to_string_lossy().chars() {
            let is_space = c.is_whitespace() && !c.is_control() && !ends_line(c);
            let is_ordinary = matches!(c, '"' | '\'' | '\\' | '\u{200c}' | '\u{200d}');
            if is_space || is_ordinary || !escaped_by_debug(c) {
                f.write_char(c)?;
            } else {
                write!(f, "{}", c.escape_debug())?;
            }
        }
        Ok(())
    })
}

/// Whether `escape_debug` escapes `c` where it does not start the text. A combining
/// mark is escaped only at the start, where nothing precedes it to combine with.
fn escaped_by_debug(c: char) -> bool {
    ['a', c].iter().collect::<String>().escape_debug().count() > 2
}

/// `token`, already JSON-quoted, with every character `escape_debug` would escape
/// that JSON leaves raw escaped the JSON way too: `\u007f`, or a surrogate pair past
/// the Basic Multilingual Plane. JSON quoting has already escaped `"`, `\` and the
/// C0 controls, so those are left as they are rather than escaped twice, and so is
/// `'`, which needs nothing inside a JSON string. The first character of each
/// string is judged as `escape_debug` judges the start of a text, so a combining
/// mark there is escaped as it would be at the start of any text.
fn escape_debug_json(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let (mut in_string, mut after_backslash, mut string_start) = (false, false, false);
    for c in token.chars() {
        let starts_string = std::mem::take(&mut string_start);
        if in_string && !after_backslash && c == '"' {
            in_string = false;
        } else if !in_string && c == '"' {
            in_string = true;
            string_start = true;
        }
        after_backslash = in_string && !after_backslash && c == '\\';
        let escaped = if starts_string {
            c.escape_debug().len() > 1
        } else {
            escaped_by_debug(c)
        };
        if matches!(c, '"' | '\\' | '\'') || !escaped {
            out.push(c);
            continue;
        }
        for unit in c.encode_utf16(&mut [0; 2]) {
            write!(out, "\\u{unit:04x}").expect("writing to a String");
        }
    }
    out
}

/// A key or selector field JSON-quoted, with no [`escape_debug`] escape left raw.
fn quote_key(key: &str) -> String {
    escape_debug_json(&quote(key))
}

/// Whether a path shows `key` as written rather than [`quote_key`]d: only when it
/// is not empty and holds no space, no `=`, no `sep` and nothing [`escape_debug`]
/// would escape. A bare key then ends at the first space or `sep`, so a key holding
/// the separator cannot pass for a nested path, an empty one cannot pass for nothing
/// at all, and a quote that opens a segment always opens a quoted key. That makes
/// paths unambiguous as bytes, not to the eye: printable non-ASCII stays bare, so
/// a key holding a look-alike of `sep` or of a space can still read like another
/// path. `--merge-key` and `--keep` read a path shown this way back as the same
/// keys, which is what the `=`, where a `--merge-key` PATH ends, is quoted for.
fn shows_bare(key: &str, sep: &str) -> bool {
    !key.is_empty()
        && !key.contains([' ', '='])
        && !key.contains(sep)
        && key.escape_debug().eq(key.chars())
}

/// A keyed record's selector, `[field=value]`, wherever a diagnostic names one: in
/// a path, or as the identity a merge key matched. `field` is the key field's path
/// from the record. `value` is a `--diff` token, whose strings are already quoted.
pub(crate) fn render_selector(field: &[String], value: impl fmt::Display, sep: &str) -> String {
    format!("[{}]", render_key(field, value, sep))
}

/// What a [`render_selector`] holds, `field=value`, for a list of records.
pub(crate) fn render_key(field: &[String], value: impl fmt::Display, sep: &str) -> String {
    let field = render_field(field, sep);
    let value = escape_debug_json(&value.to_string());
    format!("{field}={value}")
}

/// Merge-key candidates as `--merge-key` takes them, joined by `,`.
pub(crate) fn render_fields(fields: &[Vec<String>], sep: &str) -> String {
    let fields =
        fmt::from_fn(|f| write_separated(f, fields, ",", |field| render_field(field, sep)));
    fields.to_string()
}

/// A merge-key field as `--merge-key` takes it: its keys joined by `sep`, each shown
/// as [`shows_bare`] says, and quoted too when it holds the `,` that ends a field
/// there or a bracket, which would read as the end of the selector showing it.
fn render_field(field: &[String], sep: &str) -> String {
    let field = fmt::from_fn(|f| {
        write_separated(f, field, sep, |key| {
            if shows_bare(key, sep) && !key.contains([',', '[', ']']) {
                key.clone()
            } else {
                quote_key(key)
            }
        })
    });
    field.to_string()
}

/// How a path names the document itself, the empty path.
const ROOT: &str = "<root>";

impl DiagnosticPath {
    /// Render as a user-facing string: steps joined by `sep` (format-specific), or
    /// [`ROOT`] for the empty path. An index or a selector attaches directly to the
    /// preceding key with no separator (`checks[0]:when`, `servers[name="web"]`),
    /// so a key holding a `[` is quoted (`x."[b]"`) or it would read as one, and so
    /// is a key named `<root>`, or it would read as the empty path. Any other key
    /// is quoted as a `--diff` label quotes it, unless [`shows_bare`] (`"a.b"`,
    /// `"my key"`, `l.""`). A selector renders through [`render_selector`].
    pub fn render(&self, sep: &str) -> String {
        if self.is_empty() {
            return ROOT.to_string();
        }
        let mut out = String::new();
        for (i, step) in self.iter().enumerate() {
            match step {
                Step::Key(key) => {
                    if i > 0 {
                        out.push_str(sep);
                    }
                    if shows_bare(key, sep) && !key.contains('[') && key != ROOT {
                        out.push_str(key);
                    } else {
                        out.push_str(&quote_key(key));
                    }
                }
                Step::Index(index) => write!(out, "[{index}]").expect("writing to a String"),
                Step::Selector { field, value } => {
                    out.push_str(&render_selector(field, value, sep));
                }
            }
        }
        out
    }
}

impl<L: Leaf> Node<L> {
    /// A compact, leaf-level diff of `self` (old) against `new` (`+` added, `-`
    /// removed, `~` changed), with path components joined by `sep` (`.` for byte
    /// formats, `/` for a directory tree). Arrays and scalars are atomic leaves,
    /// matching the reconcile semantics, and so is an empty object below the root: it
    /// holds no leaf, so a `{}` added or removed would otherwise show nothing while
    /// `--check` reports the change. A side that holds an object with keys lists them as
    /// leaves of their own, so an emptied object, or a value that became an object, shows
    /// at its own path only as what the other side holds.
    ///
    /// An empty final path component is disambiguated by the *node* living there,
    /// not by which backend is running. A leaf under the reserved empty-string key
    /// that is a directory's own attributes (`Leaf::is_dir_attrs`, see
    /// `format::directory`) renders as a trailing `/` (or a bare `/` for the root),
    /// which reads naturally as "this directory". Any other empty key is a
    /// legitimate, distinct key (`{"": 1}` is valid JSON/YAML/TOML/plist), so its
    /// empty component is rendered as a quoted empty string (`""`) -- never a bare
    /// separator, which would be indistinguishable from a directory line.
    ///
    /// Written as it is found, by a walk of both sides that holds one path, so a deep
    /// document costs no more than its size. Ordering is by the path's *segments*, not
    /// the rendered string, in which a quoted `"a.b"` would sort before `a.z`; it also
    /// keeps a directory's own line (its final segment empty) just before its children.
    pub(crate) fn diff<'a>(&'a self, new: &'a Node<L>, sep: &'a str) -> impl fmt::Display + 'a {
        fmt::from_fn(move |f| Self::write_diff(f, [Some(self), Some(new)], sep, &mut Vec::new()))
    }

    /// [`Node::diff`]'s listing of what `old` and `new`, both at `path`, hold.
    fn write_diff<'a>(
        f: &mut fmt::Formatter<'_>,
        [old, new]: [Option<&'a Node<L>>; 2],
        sep: &str,
        path: &mut Vec<&'a str>,
    ) -> fmt::Result {
        let is_root = path.is_empty();
        let leaf = |node: Option<&'a Node<L>>| {
            node.filter(|node| !matches!(node, Node::Map(map) if is_root || !map.is_empty()))
        };
        let label = |leaf: &Node<L>| {
            // Decided from the node at this path, not the backend: only a directory's
            // own-attributes leaf collapses an empty component to a bare separator.
            // `diff` can't name `FsLeaf`, so the leaf answers through `is_dir_attrs`.
            let is_dir_attrs = matches!(leaf, Node::Leaf(leaf) if leaf.is_dir_attrs());
            Self::diff_label(path, sep, is_dir_attrs)
        };
        match (leaf(old), leaf(new)) {
            (None, Some(new)) => writeln!(f, "+ {} = {new}", label(new))?,
            (Some(old), None) => writeln!(f, "- {} = {old}", label(old))?,
            (Some(old), Some(new)) if old != new => {
                let [old_shown, new_shown] = old.shown_beside(new);
                writeln!(f, "~ {}: {old_shown} => {new_shown}", label(old))?;
            }
            _ => {}
        }

        let [old, new] = [old, new].map(|node| node.and_then(Node::as_map));
        let mut keys: Vec<&'a String> = [old, new]
            .into_iter()
            .flatten()
            .flat_map(IndexMap::keys)
            .collect();
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            let children = [old, new].map(|map| map.and_then(|map| map.get(key)));
            path.push(key);
            Self::write_diff(f, children, sep, path)?;
            path.pop();
        }
        Ok(())
    }

    /// `self` and `new`, which differ, with what tells them apart where they print alike.
    fn shown_beside(&self, new: &Node<L>) -> [String; 2] {
        let shown = [self, new].map(ToString::to_string);
        match (self, new) {
            (Node::Leaf(old), Node::Leaf(new)) if shown[0] == shown[1] => {
                old.told_apart(new).map(|token| escape_debug_json(&token))
            }
            _ => shown,
        }
    }

    /// The `--diff` label for a leaf path. When the leaf at `path` is a directory's
    /// own attributes (`is_dir_attrs`), the empty-string component renders as `sep`,
    /// giving the bare-`/` root line or a trailing-`/` subdirectory line.
    ///
    /// Any other key is shown bare only when [`shows_bare`] says so, and is otherwise
    /// JSON-quoted. A bare label then ends at the first space, so a key cannot pass
    /// for the ` = ` or `: ` that ends it, and an empty one cannot pass for a
    /// directory line.
    fn diff_label(path: &[&str], sep: &str, is_dir_attrs: bool) -> String {
        let label = fmt::from_fn(|f| {
            write_separated(f, path, sep, |key| {
                if shows_bare(key, sep) || (key.is_empty() && is_dir_attrs) {
                    (*key).to_owned()
                } else {
                    quote_key(key)
                }
            })
        })
        .to_string();
        if is_dir_attrs && label.is_empty() {
            sep.to_string()
        } else {
            label
        }
    }
}

/// A compact, single-line token for `--diff`. JSON-representable values match
/// `serde_json`'s compact form; values JSON has no spelling for get a readable
/// token instead: plist's `<date ...>` / `<data N bytes>` / `<uid N>`, TOML's
/// `<datetime ...>`, and `inf` / `nan` for a non-finite float.
///
/// Every value a warning or `--diff` shows goes through here, so the characters
/// `escape_debug` escapes but JSON quoting leaves raw (a C1 control, a bidi
/// override) are escaped here too, the JSON way, as in a selector's value, and so
/// is one in a token no JSON quoting touched, such as a directory symlink's target.
impl<L: Leaf> fmt::Display for Node<L> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let token = fmt::from_fn(|f| self.write_token(f)).to_string();
        f.write_str(&escape_debug_json(&token))
    }
}

impl<L: Leaf> Node<L> {
    /// The token [`Node`]'s `Display` escapes.
    fn write_token(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Node::Map(m) => {
                f.write_str("{")?;
                write_separated(f, m, ",", |(key, value)| {
                    fmt::from_fn(move |f| {
                        write!(f, "{}:", quote(key))?;
                        value.write_token(f)
                    })
                })?;
                f.write_str("}")
            }
            Node::Array(a) => {
                f.write_str("[")?;
                write_separated(f, a, ",", |element| {
                    fmt::from_fn(move |f| element.write_token(f))
                })?;
                f.write_str("]")
            }
            Node::Leaf(l) => fmt::Display::fmt(l, f),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{escape_debug, render_f64, render_fields, show_path};
    use crate::format::json::JsonLeaf;
    use crate::format::{Format, Json};
    use crate::value::Node;
    use crate::warning::{DiagnosticPath, Step};

    fn json(text: &str) -> Node<JsonLeaf> {
        Json::parse(text.as_bytes()).unwrap()
    }

    /// A path of object keys.
    fn keys(segments: &[&str]) -> DiagnosticPath {
        segments.iter().map(|s| Step::Key(s.to_string())).collect()
    }

    #[test]
    fn path_render_uses_the_given_separator() {
        let p = keys(&["a", "b"]);
        assert_eq!(p.render("."), "a.b");
        assert_eq!(p.render(":"), "a:b");
        assert_eq!(DiagnosticPath::new().render(":"), "<root>"); // empty path
    }

    #[test]
    fn path_render_attaches_element_selector_to_the_preceding_key() {
        let mut p = keys(&["tags"]);
        p.prepend(Step::Selector {
            field: vec!["name".to_string()],
            value: "\"web\"".to_string(),
        });
        p.prepend(Step::Key("servers".to_string()));
        assert_eq!(p.render("."), "servers[name=\"web\"].tags");
        assert_eq!(p.render(":"), "servers[name=\"web\"]:tags");
    }

    #[test]
    fn path_render_attaches_an_index_to_the_preceding_key() {
        let mut p = keys(&["checks"]);
        p.push(Step::Index(2));
        p.push(Step::Key("when".to_string()));
        assert_eq!(p.render(":"), "checks[2]:when");
        // A key spelled like an index is quoted, so the two cannot be confused.
        assert_eq!(
            keys(&["checks", "[2]", "when"]).render(":"),
            r#"checks:"[2]":when"#
        );
    }

    #[test]
    fn path_render_quotes_a_key_that_would_read_as_a_selector() {
        assert_eq!(keys(&["x", "[b]"]).render("."), r#"x."[b]""#);
        assert_eq!(keys(&["x", "a[b]"]).render(":"), r#"x:"a[b]""#);
        assert_eq!(keys(&["[b]", "y"]).render("."), r#""[b]".y"#);
        // A key opening with a quote is quoted too, so `"[b]"` cannot be forged.
        assert_eq!(keys(&[r#""[b]""#]).render("."), r#""\"[b]\"""#);
    }

    /// A selector's `app.id` is a field nested in `app`, so a key of that name is quoted.
    #[test]
    fn a_selector_tells_a_nested_field_from_a_key_holding_the_separator() {
        let selector = |field: &[&str], sep: &str| {
            let field = field.iter().map(ToString::to_string).collect();
            DiagnosticPath::from_iter([Step::Selector {
                field,
                value: "1".to_string(),
            }])
            .render(sep)
        };
        assert_eq!(selector(&["app", "id"], "."), "[app.id=1]");
        assert_eq!(selector(&["app.id"], "."), r#"["app.id"=1]"#);
        assert_eq!(selector(&["app.id"], ":"), "[app.id=1]");
        assert_eq!(selector(&["m", "a:b"], ":"), r#"[m:"a:b"=1]"#);
    }

    #[test]
    fn a_selector_quotes_an_empty_field() {
        let mut path = keys(&["s"]);
        path.push(Step::Selector {
            field: vec![String::new()],
            value: "1".to_string(),
        });
        assert_eq!(path.render("."), r#"s[""=1]"#);
    }

    #[test]
    fn merge_key_candidates_quote_a_key_that_would_not_read_back() {
        let fields = |keys: &[&str]| {
            keys.iter()
                .map(|key| vec![key.to_string()])
                .collect::<Vec<_>>()
        };
        assert_eq!(render_fields(&fields(&["n", "@id"]), "/"), "n,@id");
        assert_eq!(
            render_fields(&fields(&["a,b", "", "c d", "e=f"]), "."),
            r#""a,b","","c d","e=f""#
        );
    }

    #[test]
    fn path_render_quotes_an_empty_key() {
        assert_eq!(keys(&["l", ""]).render("."), r#"l."""#);
        assert_eq!(keys(&["", "x"]).render(":"), r#""":x"#);
        assert_eq!(keys(&[""]).render("."), r#""""#);
    }

    #[test]
    fn path_render_leaves_other_punctuation_unquoted() {
        assert_eq!(keys(&["a]", "b,c", "d-e"]).render("."), "a].b,c.d-e");
        // A `=` ends a `--merge-key` PATH, so a key holding one is JSON-quoted too.
        assert_eq!(keys(&["a", "b=c"]).render("."), r#"a."b=c""#);
        // A key holding a quote, an apostrophe or a backslash is JSON-quoted.
        assert_eq!(keys(&["d'e"]).render("."), r#""d'e""#);
        assert_eq!(keys(&[r#"d"e\f"#]).render("."), r#""d\"e\\f""#);
    }

    /// A key holding a control byte is quoted, and the byte escaped the JSON way.
    #[test]
    fn path_render_escapes_a_control_byte_in_a_quoted_key_as_json_does() {
        let escape = char::from(0x1b_u8);
        let backslash = '\\';
        let bracketed = format!("{escape}[b]");
        let no_bracket = format!("{escape}b");
        assert_eq!(keys(&["x", &bracketed]).render("."), r#"x."\u001b[b]""#);
        assert_eq!(
            keys(&["x", &no_bracket]).render("."),
            format!(r#"x."{backslash}u001bb""#)
        );
    }

    /// JSON leaves DEL raw, which would reach the terminal, so a quoted key
    /// escapes it too.
    #[test]
    fn path_render_escapes_a_delete_byte_in_a_quoted_key() {
        let delete = format!("[{}", char::from(0x7f_u8));
        assert_eq!(keys(&["x", &delete]).render("."), r#"x."[\u007f""#);
    }

    #[test]
    fn a_value_escapes_what_json_quoting_leaves_raw() {
        let (csi, rlo) = (
            char::from_u32(0x9b).unwrap(),
            char::from_u32(0x202e).unwrap(),
        );
        let node = json(&format!(r#"{{"k{rlo}":["{csi}2J{rlo}", 1]}}"#));
        assert_eq!(node.to_string(), r#"{"k\u202e":["\u009b2J\u202e",1]}"#);
    }

    #[test]
    fn a_path_is_escaped_only_where_it_could_reach_the_terminal() {
        let ordinary = "/Tom's \"é\"/日本 cafe\u{301}/9.41\u{202f}PM\u{a0}\u{3000}\\x\u{200c}y\u{1f468}\u{200d}\u{1f467}.png";
        assert_eq!(show_path(Path::new(ordinary)).to_string(), ordinary);
        let hostile = Path::new("a\nb\r\t\u{1b}[2J\u{9b}\u{202e}\u{2028}");
        assert_eq!(
            show_path(hostile).to_string(),
            r"a\nb\r\t\u{1b}[2J\u{9b}\u{202e}\u{2028}"
        );
    }

    #[test]
    fn escape_debug_escapes_as_rust_debug_formatting_does() {
        let text: String = ['a', ' ', '~', '\u{1f}', '\u{7f}', '\u{85}', '\u{202e}', 'é']
            .iter()
            .collect();
        assert_eq!(escape_debug(&text), r"a ~\u{1f}\u{7f}\u{85}\u{202e}é");
        assert_eq!(escape_debug("plain key"), "plain key");
        // Format characters a hand-kept list missed, a non-ASCII space, and the
        // characters `escape_debug` writes with a short escape.
        let more: String = [
            '\u{600}', '\u{8e2}', '\u{a0}', '\t', '\n', '\r', '"', '\\', '\'',
        ]
        .iter()
        .collect();
        assert_eq!(escape_debug(&more), r#"\u{600}\u{8e2}\u{a0}\t\n\r\"\\\'"#);
    }

    /// Inside a quoted token JSON's own escapes stand, so `\` and `"` are not escaped
    /// twice and `'` is left alone; and a combining mark that starts a string is
    /// escaped there as `escape_debug` escapes one at the start of any text.
    #[test]
    fn a_quoted_token_is_escaped_once_and_judges_a_string_start_as_escape_debug_does() {
        assert_eq!(keys(&[r"[a\b'c"]).render("."), r#""[a\\b'c""#);
        let acute = char::from_u32(0x301).unwrap();
        let mark_first = format!("{acute}[x");
        assert_eq!(keys(&[&mark_first]).render("."), r#""\u0301[x""#);
        assert_eq!(
            keys(&[&format!("a{acute}")]).render("."),
            format!("a{acute}")
        );
        let mut selector = keys(&["t"]);
        selector.prepend(Step::Selector {
            field: vec!["n".to_string()],
            value: format!("\"{acute}\""),
        });
        selector.prepend(Step::Key("s".to_string()));
        assert_eq!(selector.render("."), r#"s[n="\u0301"].t"#);
        // Only a string's opening quote starts it: not an escaped quote inside it, and
        // not the quote that closes the string before it.
        let after_escaped_quote = format!("[a\"{acute}");
        assert_eq!(
            keys(&[&after_escaped_quote]).render("."),
            format!(r#""[a\"{acute}""#)
        );
        let after_two_escaped_quotes = format!("[a\"\"{acute}");
        assert_eq!(
            keys(&[&after_two_escaped_quotes]).render("."),
            format!(r#""[a\"\"{acute}""#)
        );
        let mut two_strings = keys(&["t"]);
        two_strings.prepend(Step::Selector {
            field: vec!["n".to_string()],
            value: format!("{{\"a{acute}\":\"{acute}\"}}"),
        });
        two_strings.prepend(Step::Key("s".to_string()));
        assert_eq!(
            two_strings.render("."),
            format!(r#"s[n={{"a{acute}":"\u0301"}}].t"#)
        );
    }

    /// A key a terminal would act on -- a C1 control, a bidi override -- is escaped
    /// wherever a path shows it: in a key, a key holding `[`, a selector and `--diff`.
    #[test]
    fn path_render_escapes_c1_and_bidi_characters() {
        let next_line = char::from_u32(0x85).unwrap();
        let override_ = char::from_u32(0x202e).unwrap();
        let tag = char::from_u32(0xe0041).unwrap();
        let no_bracket = format!("a{next_line}b{override_}");
        let backslash = '\\';
        assert_eq!(
            keys(&["x", &no_bracket]).render("."),
            format!(r#"x."a{backslash}u0085b{backslash}u202e""#)
        );
        let bracketed = format!("[{next_line}{override_}{tag}");
        assert_eq!(
            keys(&["x", &bracketed]).render("."),
            r#"x."[\u0085\u202e\udb40\udc41""#
        );

        let mut selector = keys(&["tags"]);
        selector.prepend(Step::Selector {
            field: vec![format!("n{override_}")],
            value: format!("\"w{next_line}{}\"", char::from(0x7f_u8)),
        });
        selector.prepend(Step::Key("s".to_string()));
        assert_eq!(selector.render(":"), r#"s["n\u202e"="w\u0085\u007f"]:tags"#);

        let diff = json(&format!(r#"{{"k{override_}":1}}"#))
            .diff(&json("{}"), ".")
            .to_string();
        assert_eq!(diff, format!("- \"k{}u202e\" = 1\n", '\\'));
    }

    /// A path in a warning or refusal is unambiguous the same way as a `--diff`
    /// label: a key holding the separator, a space or an escape is JSON-quoted.
    #[test]
    fn path_render_tells_apart_keys_that_would_otherwise_render_alike() {
        let backslash = '\\';
        assert_eq!(keys(&["a", "b"]).render("."), "a.b");
        assert_eq!(keys(&["a.b"]).render("."), r#""a.b""#);
        assert_eq!(keys(&["a:b", "c.d"]).render(":"), r#""a:b":c.d"#);
        assert_eq!(keys(&["my key", "x"]).render("."), r#""my key".x"#);
        assert_eq!(keys(&["a ", "x"]).render("."), r#""a ".x"#);
        assert_eq!(
            keys(&["it's", "a\"b"]).render("."),
            format!(r#""it's"."a{backslash}"b""#)
        );
        assert_eq!(
            keys(&["k\u{1b}"]).render("."),
            format!(r#""k{backslash}u001b""#)
        );
        assert_eq!(keys(&["plain_key-1", "a,b"]).render("."), "plain_key-1.a,b");
        assert_eq!(keys(&["<root>"]).render("."), r#""<root>""#);
        assert_eq!(keys(&["x", "<root>"]).render("."), r#"x."<root>""#);
    }

    /// A `--diff` label is unambiguous: a bare key holds no space, separator or
    /// escape, so the label ends at the first space and any other key is a JSON
    /// string.
    #[test]
    fn diff_labels_tell_apart_keys_that_would_otherwise_render_alike() {
        let backslash = '\\';
        let cases = [
            (r#"{"a":{"b":1}}"#.to_string(), "+ a.b = 1\n".to_string()),
            (r#"{"a.b":1}"#.to_string(), "+ \"a.b\" = 1\n".to_string()),
            (
                r#"{"a = 1":2}"#.to_string(),
                "+ \"a = 1\" = 2\n".to_string(),
            ),
            (r#"{"a ":1}"#.to_string(), "+ \"a \" = 1\n".to_string()),
            (r#"{"a: b":1}"#.to_string(), "+ \"a: b\" = 1\n".to_string()),
            (
                r#"{"\"a\"":1}"#.to_string(),
                format!("+ \"{backslash}\"a{backslash}\"\" = 1\n"),
            ),
            (
                format!(r#"{{"a{backslash}{backslash}b":1}}"#),
                format!("+ \"a{backslash}{backslash}b\" = 1\n"),
            ),
            (
                format!(r#"{{"a{backslash}u001b":1}}"#),
                format!("+ \"a{backslash}u001b\" = 1\n"),
            ),
            (
                r#"{"don't":1}"#.to_string(),
                "+ \"don't\" = 1\n".to_string(),
            ),
            (r#"{"x":{"":1}}"#.to_string(), "+ x.\"\" = 1\n".to_string()),
            (
                r#"{"plain_key-1":{"a,b":1}}"#.to_string(),
                "+ plain_key-1.a,b = 1\n".to_string(),
            ),
            (r#"{"a=b":1}"#.to_string(), "+ \"a=b\" = 1\n".to_string()),
        ];
        for (new, expected) in cases {
            let diff = json("{}").diff(&json(&new), ".").to_string();
            assert_eq!(diff, expected, "{new}");
        }
        assert_eq!(
            json(r#"{"a:b":1,"c.d":2}"#)
                .diff(&json("{}"), ":")
                .to_string(),
            "- \"a:b\" = 1\n- c.d = 2\n"
        );
    }

    /// A selector field holding a bracket would read as the selector's own end, so
    /// it is quoted like a key that would read as a selector.
    #[test]
    fn path_render_quotes_a_selector_field_holding_a_bracket() {
        let selector = |field: &str| {
            let mut p = keys(&["tags"]);
            p.prepend(Step::Selector {
                field: vec![field.to_string()],
                value: "1".to_string(),
            });
            p.prepend(Step::Key("s".to_string()));
            p.render(".")
        };
        assert_eq!(selector("a]b"), r#"s["a]b"=1].tags"#);
        assert_eq!(selector("[a"), r#"s["[a"=1].tags"#);
        assert_eq!(selector(r#""a"#), r#"s["\"a"=1].tags"#);
        for field in ["a=b", "a,b", "d'e", " x"] {
            assert_eq!(selector(field), format!("s[\"{field}\"=1].tags"));
        }
        let nested = DiagnosticPath::from_iter([
            Step::Key("s".to_string()),
            Step::Selector {
                field: vec!["a".to_string(), "b]".to_string(), "c d".to_string()],
                value: "1".to_string(),
            },
        ]);
        assert_eq!(nested.render("."), r#"s[a."b]"."c d"=1]"#);
        assert_eq!(nested.render(":"), r#"s[a:"b]":"c d"=1]"#);
        let next_line = char::from_u32(0x85).unwrap();
        assert_eq!(
            selector(&format!("a]{next_line}")),
            r#"s["a]\u0085"=1].tags"#
        );
    }

    /// The boundaries where a writer switches between decimal and exponent
    /// notation, plus the extremes of the type.
    const EDGE_CASES: &[f64] = &[
        0.0,
        -0.0,
        0.1,
        1.5,
        1e-6,
        5e-6,
        9.9e-6,
        1e-5,
        1.5e-5,
        9e-5,
        9.99e-5,
        1e-4,
        1e13,
        1.5e13,
        9.999e15,
        1e15,
        1e16,
        1e17,
        1.234e20,
        1e300,
        -1e-5,
        -1.5e-5,
        -0.1,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
    ];

    #[test]
    fn matches_serde_json_byte_for_byte() {
        for &v in EDGE_CASES {
            assert_eq!(
                render_f64(v),
                serde_json::to_string(&v).unwrap(),
                "mismatch for {v:e}"
            );
        }
        assert_eq!(render_f64(f64::NAN), "nan");
        assert_eq!(render_f64(-f64::NAN), "-nan");
        assert_eq!(render_f64(f64::INFINITY), "inf");
        assert_eq!(render_f64(f64::NEG_INFINITY), "-inf");
    }

    /// The edge-case list above passed against a hand-rolled `{:?}` renderer that
    /// in fact disagreed with serde_json on 3.6% of `[1e13, 1e16)` -- a fixed
    /// corpus only ever proves the cases someone already thought of. This sweeps
    /// the whole type instead, so a renderer that diverges anywhere has to be
    /// lucky across 200k tries rather than across one list.
    #[test]
    fn matches_serde_json_across_the_whole_range() {
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut compared = 0;
        for _ in 0..200_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let v = f64::from_bits(state);
            if !v.is_finite() {
                continue;
            }
            assert_eq!(
                render_f64(v),
                serde_json::to_string(&v).unwrap(),
                "mismatch for bits {state:#018x}"
            );
            compared += 1;
        }
        // A renderer that started declining values would otherwise pass vacuously.
        assert!(compared > 190_000, "only compared {compared} values");
    }
}
