//! Behaviour every byte format shares, run once per format. Each case is written
//! as JSON and rendered into each format's own syntax, so a format that drifts
//! from the rest fails here under its own name.

use std::fmt::Write;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

use serde_json::{json, Map, Value};

mod common;
use common::{run, Fixture};

#[derive(Clone, Copy, Debug)]
enum Format {
    Json,
    Yaml,
    Toml,
    Plist,
}

const FORMATS: [Format; 4] = [Format::Json, Format::Yaml, Format::Toml, Format::Plist];

impl Format {
    fn subcommand(self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Yaml => "yaml",
            Format::Toml => "toml",
            Format::Plist => "plist",
        }
    }

    /// The format's name as config-graft's diagnostics spell it.
    fn name(self) -> &'static str {
        match self {
            Format::Json => "JSON",
            Format::Yaml => "YAML",
            Format::Toml => "TOML",
            Format::Plist => "plist",
        }
    }

    /// The separator between key-path segments in diagnostics.
    fn sep(self) -> &'static str {
        match self {
            Format::Plist => ":",
            _ => ".",
        }
    }

    /// A `--merge-key` spec written with `.`, in this format's separator.
    fn merge_key(self, spec: &str) -> String {
        format!("--merge-key={}", spec.replace('.', self.sep()))
    }

    /// The format's mapping, as a refusal of a non-mapping TARGET names it.
    fn mapping(self) -> &'static str {
        match self {
            Format::Json => "an object",
            Format::Yaml => "a mapping",
            Format::Toml => "a table",
            Format::Plist => "a dictionary",
        }
    }

    /// The mapping DESIRED's root must be, as the refusal names it.
    fn root(self) -> &'static str {
        match self {
            Format::Json => "a JSON object",
            Format::Yaml => "a YAML mapping",
            Format::Toml => "a TOML table",
            Format::Plist => "a plist dictionary",
        }
    }

    /// `doc`, a JSON object of strings, integers, floats, booleans, arrays and
    /// objects, in this format's own syntax. Keys are written as [`key_text`] says,
    /// and strings in JSON's quoting, which YAML and TOML read alike for ASCII text.
    fn render(self, doc: &Value) -> Vec<u8> {
        match self {
            Format::Json => serde_json::to_vec_pretty(doc).unwrap(),
            Format::Yaml => yaml_document(doc).into_bytes(),
            Format::Toml => toml_document(doc).into_bytes(),
            Format::Plist => {
                let mut out = Vec::new();
                to_plist(doc).to_writer_xml(&mut out).unwrap();
                out
            }
        }
    }

    /// The document `bytes` hold, read back as JSON.
    fn decode(self, bytes: &[u8]) -> Value {
        let text = || std::str::from_utf8(bytes).unwrap();
        match self {
            Format::Json => serde_json::from_slice(bytes).unwrap(),
            Format::Yaml => {
                use saphyr::LoadableYamlNode;
                let docs = saphyr::Yaml::load_from_str(text()).unwrap();
                docs.first().map_or_else(|| json!({}), from_yaml)
            }
            Format::Toml => {
                let doc: toml_edit::DocumentMut = text().parse().unwrap();
                from_toml_table(doc.as_table())
            }
            Format::Plist => {
                from_plist(&plist::Value::from_reader(std::io::Cursor::new(bytes)).unwrap())
            }
        }
    }

    /// A document this format cannot parse.
    fn invalid(self) -> &'static [u8] {
        match self {
            Format::Json => b"{\"a\":",
            Format::Yaml => b"a: [\n",
            Format::Toml => b"a =\n",
            Format::Plist => b"<plist><dict><key>a</key>",
        }
    }

    /// A document whose root is an array, or `None` for TOML, whose root is always
    /// a table.
    fn array_root(self) -> Option<Vec<u8>> {
        match self {
            Format::Toml => None,
            Format::Plist => {
                let mut out = Vec::new();
                plist::Value::Array(vec![plist::Value::Integer(1.into())])
                    .to_writer_xml(&mut out)
                    .unwrap();
                Some(out)
            }
            Format::Json => Some(b"[1]\n".to_vec()),
            Format::Yaml => Some(b"- 1\n".to_vec()),
        }
    }
}

/// `key` as YAML and TOML write it: bare, as people do, when it is an identifier, and
/// otherwise in JSON's quoting, which both read alike for ASCII text.
fn key_text(key: &str) -> String {
    if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return key.to_string();
    }
    Value::from(key).to_string()
}

fn yaml_document(doc: &Value) -> String {
    let mut out = String::new();
    match doc {
        Value::Object(map) if map.is_empty() => out.push_str("{}\n"),
        _ => yaml_block(doc, 0, &mut out),
    }
    out
}

/// A non-empty object or array in YAML block style, at `indent`. A mapping in a
/// sequence starts on its item's dash line.
fn yaml_block(doc: &Value, indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    match doc {
        Value::Object(map) => {
            for (key, value) in map {
                write!(out, "{pad}{}:", key_text(key)).unwrap();
                yaml_entry(value, indent, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                if item.as_object().is_some_and(|map| !map.is_empty()) {
                    let mut entries = String::new();
                    yaml_block(item, indent + 2, &mut entries);
                    write!(out, "{pad}- {}", &entries[indent + 2..]).unwrap();
                } else {
                    write!(out, "{pad}-").unwrap();
                    yaml_entry(item, indent, out);
                }
            }
        }
        scalar => unreachable!("not a collection: {scalar}"),
    }
}

/// What follows a key's colon or an item's dash: a nested block, or an inline
/// scalar or empty collection.
fn yaml_entry(value: &Value, indent: usize, out: &mut String) {
    let nested = match value {
        Value::Object(map) => !map.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => false,
    };
    if nested {
        out.push('\n');
        yaml_block(value, indent + 2, out);
    } else {
        writeln!(out, " {value}").unwrap();
    }
}

/// `doc` as TOML: each table's plain keys, then its non-empty sub-tables as
/// `[section]`s.
fn toml_document(doc: &Value) -> String {
    let mut out = String::new();
    toml_table(
        doc.as_object().expect("a TOML root is a table"),
        &[],
        &mut out,
    );
    out
}

fn toml_table(map: &Map<String, Value>, path: &[String], out: &mut String) {
    fn section(value: &Value) -> Option<&Map<String, Value>> {
        value.as_object().filter(|table| !table.is_empty())
    }
    for (key, value) in map.iter().filter(|(_, value)| section(value).is_none()) {
        writeln!(out, "{} = {}", key_text(key), toml_inline(value)).unwrap();
    }
    for (key, table) in map
        .iter()
        .filter_map(|(key, value)| Some((key, section(value)?)))
    {
        let path = [path, &[key_text(key)]].concat();
        writeln!(out, "\n[{}]", path.join(".")).unwrap();
        toml_table(table, &path, out);
    }
}

fn toml_inline(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let entries: Vec<String> = map
                .iter()
                .map(|(key, value)| format!("{} = {}", key_text(key), toml_inline(value)))
                .collect();
            format!("{{{}}}", entries.join(", "))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(toml_inline).collect();
            format!("[{}]", items.join(", "))
        }
        scalar => scalar.to_string(),
    }
}

fn to_plist(value: &Value) -> plist::Value {
    match value {
        Value::Object(map) => plist::Value::Dictionary(
            map.iter()
                .map(|(key, value)| (key.clone(), to_plist(value)))
                .collect(),
        ),
        Value::Array(items) => plist::Value::Array(items.iter().map(to_plist).collect()),
        Value::Bool(b) => plist::Value::Boolean(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => plist::Value::Integer(i.into()),
            None => plist::Value::Real(n.as_f64().unwrap()),
        },
        Value::String(s) => plist::Value::String(s.clone()),
        Value::Null => unreachable!("plist has no null"),
    }
}

fn from_plist(value: &plist::Value) -> Value {
    match value {
        plist::Value::Dictionary(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), from_plist(value)))
                .collect(),
        ),
        plist::Value::Array(items) => Value::Array(items.iter().map(from_plist).collect()),
        plist::Value::Boolean(b) => json!(b),
        plist::Value::Integer(i) => json!(i.as_signed().unwrap()),
        plist::Value::Real(r) => json!(r),
        plist::Value::String(s) => json!(s),
        other => unreachable!("not used by the matrix: {other:?}"),
    }
}

fn from_yaml(value: &saphyr::Yaml<'_>) -> Value {
    use saphyr::{Scalar, Yaml};
    match value {
        Yaml::Mapping(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.as_str().unwrap().to_string(), from_yaml(value)))
                .collect(),
        ),
        Yaml::Sequence(items) => Value::Array(items.iter().map(from_yaml).collect()),
        Yaml::Value(Scalar::Boolean(b)) => json!(b),
        Yaml::Value(Scalar::Integer(i)) => json!(i),
        Yaml::Value(Scalar::FloatingPoint(f)) => json!(f.into_inner()),
        Yaml::Value(Scalar::String(s)) => json!(s),
        other => unreachable!("not used by the matrix: {other:?}"),
    }
}

fn from_toml_table(table: &toml_edit::Table) -> Value {
    Value::Object(
        table
            .iter()
            .map(|(key, item)| (key.to_string(), from_toml_item(item)))
            .collect(),
    )
}

fn from_toml_item(item: &toml_edit::Item) -> Value {
    match item {
        toml_edit::Item::Table(table) => from_toml_table(table),
        toml_edit::Item::Value(value) => from_toml_value(value),
        toml_edit::Item::ArrayOfTables(tables) => {
            Value::Array(tables.iter().map(from_toml_table).collect())
        }
        toml_edit::Item::None => unreachable!("an empty item"),
    }
}

fn from_toml_value(value: &toml_edit::Value) -> Value {
    use toml_edit::Value as V;
    match value {
        V::Boolean(b) => json!(b.value()),
        V::Integer(i) => json!(i.value()),
        V::Float(f) => json!(f.value()),
        V::String(s) => json!(s.value()),
        V::Array(items) => Value::Array(items.iter().map(from_toml_value).collect()),
        V::InlineTable(table) => Value::Object(
            table
                .iter()
                .map(|(key, value)| (key.to_string(), from_toml_value(value)))
                .collect(),
        ),
        other => unreachable!("not used by the matrix: {other}"),
    }
}

/// One run's scratch directory: TARGET, DESIRED and, when given, BASE, each
/// rendered in `format`.
struct Case {
    format: Format,
    fx: Fixture,
}

impl Case {
    fn new(format: Format, target: Option<&Value>, desired: &Value, base: Option<&Value>) -> Case {
        let fx = Fixture::new(format.subcommand());
        if let Some(target) = target {
            fs::write(fx.target(), format.render(target)).unwrap();
        }
        fs::write(fx.desired(), format.render(desired)).unwrap();
        if let Some(base) = base {
            fs::write(fx.base(), format.render(base)).unwrap();
        }
        Case { format, fx }
    }

    /// Run with `flags` ahead of TARGET, DESIRED and BASE (when there is one).
    fn run(&self, flags: &[&str]) -> Output {
        let (target, desired, base) = (self.fx.target(), self.fx.desired(), self.fx.base());
        let mut args = vec![self.format.subcommand()];
        args.extend(flags);
        args.push(target.to_str().unwrap());
        args.push(desired.to_str().unwrap());
        if base.exists() {
            args.push(base.to_str().unwrap());
        }
        run(&args)
    }

    /// Run with `flags`, which must succeed without a word on stderr.
    fn applies(&self, flags: &[&str]) -> Output {
        let out = self.run(flags);
        assert!(out.status.success(), "{:?}: {out:?}", self.format);
        assert!(out.stderr.is_empty(), "{:?}: {out:?}", self.format);
        out
    }

    fn target_bytes(&self) -> Vec<u8> {
        fs::read(self.fx.target()).unwrap()
    }

    fn written(&self) -> Value {
        self.format.decode(&self.target_bytes())
    }
}

/// Reconcile `desired` over `target` (and `base`) with `flags` in every format,
/// and check each writes `expected`.
fn writes(target: &Value, desired: &Value, base: Option<&Value>, flags: &[&str], expected: &Value) {
    for format in FORMATS {
        let case = Case::new(format, Some(target), desired, base);
        case.applies(flags);
        assert_eq!(&case.written(), expected, "{format:?} {flags:?}");
    }
}

#[test]
fn a_three_way_reconcile_prunes_only_what_base_still_holds() {
    // `a` is pruned (TARGET still holds BASE's value), `b` is kept (the user edited
    // it), `app` is kept (never managed), and `c` is added.
    writes(
        &json!({"a": 1, "b": 5, "app": true}),
        &json!({"c": 3}),
        Some(&json!({"a": 1, "b": 2})),
        &[],
        &json!({"b": 5, "app": true, "c": 3}),
    );
}

#[test]
fn no_prune_keeps_a_key_dropped_from_desired() {
    writes(
        &json!({"a": 1, "b": 2}),
        &json!({"a": 1}),
        Some(&json!({"a": 1, "b": 2})),
        &["--no-prune"],
        &json!({"a": 1, "b": 2}),
    );
}

/// Handing keys to the app: DESIRED drops them, BASE still holds them, and only the
/// one not named is pruned. A later run without the flag prunes nothing, once BASE
/// no longer holds them.
#[test]
fn a_kept_key_stays_while_other_dropped_keys_are_pruned() {
    let held = json!({"a": 1, "drop": 1, "ui": {"font": {"size": 2}, "theme": "dark"}});
    let released = json!({"a": 1, "ui": {"font": {"size": 2}}});
    for format in FORMATS {
        let case = Case::new(format, Some(&held), &json!({"a": 1}), Some(&held));
        let nested = format!("ui{}font", format.sep());
        case.applies(&["--keep", &nested, "--keep", "missing"]);
        assert_eq!(case.written(), released, "{format:?}");
    }
    writes(
        &released,
        &json!({"a": 1}),
        Some(&json!({"a": 1})),
        &[],
        &released,
    );
}

#[test]
fn no_prune_keeps_array_elements_and_records_dropped_from_desired() {
    let target = json!({"l": [1, 2, 3], "s": [{"n": "a", "v": 1}, {"n": "b", "v": 2}]});
    writes(
        &target,
        &json!({"l": [1, 3], "s": [{"n": "b", "v": 2}]}),
        Some(&target),
        &["--no-prune", "--merge-key", "n"],
        &target,
    );
}

#[test]
fn without_a_base_nothing_is_pruned() {
    writes(
        &json!({"a": 1, "b": 2}),
        &json!({"a": 1}),
        None,
        &[],
        &json!({"a": 1, "b": 2}),
    );
}

#[test]
fn an_empty_base_is_no_base_and_the_flag_form_is_a_base() {
    for format in FORMATS {
        let case = Case::new(
            format,
            Some(&json!({"a": 1, "b": 2})),
            &json!({"a": 1}),
            None,
        );
        let base = case.fx.base();
        fs::write(&base, format.render(&json!({"a": 1, "b": 2}))).unwrap();
        let (target, desired) = (case.fx.target(), case.fx.desired());
        let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
        let base = base.to_str().unwrap();
        let name = format.subcommand();

        for args in [
            [&[name][..], &paths, &[""]].concat(),
            [&[name, "--base", ""][..], &paths].concat(),
        ] {
            let out = run(&args);
            assert!(out.status.success(), "{format:?} {args:?}: {out:?}");
            assert_eq!(
                case.written(),
                json!({"a": 1, "b": 2}),
                "{format:?} {args:?}"
            );
        }
        let out = run(&[&[name, "--base", base][..], &paths].concat());
        assert!(out.status.success(), "{format:?}: {out:?}");
        assert_eq!(case.written(), json!({"a": 1}), "{format:?}");
    }
}

#[test]
fn an_unusable_base_disables_pruning_and_says_why() {
    /// What is wrong with BASE.
    enum Broken {
        Holds(&'static [u8]),
        NoReadPermission,
    }
    for format in FORMATS {
        let mut cases = vec![
            (Broken::Holds(b"{ not valid"), "exists but is not valid"),
            (Broken::NoReadPermission, "Permission denied"),
        ];
        // A form feed is content, not whitespace: YAML reads it as a plain scalar.
        let form_feed = match format {
            Format::Yaml => "its root is not",
            _ => "exists but is not valid",
        };
        cases.push((Broken::Holds(b"\x0c"), form_feed));
        let not_a_mapping: Option<&'static [u8]> = match format {
            Format::Json => Some(b"[1]"),
            Format::Yaml => Some(b"- 1\n"),
            Format::Plist => Some(b"<plist version=\"1.0\"><array/></plist>"),
            // A TOML document's root is always a table.
            Format::Toml => None,
        };
        if let Some(bytes) = not_a_mapping {
            cases.push((Broken::Holds(bytes), "its root is not"));
        }
        for (broken, why) in cases {
            let case = Case::new(
                format,
                Some(&json!({"a": 1, "b": 2})),
                &json!({"a": 1}),
                Some(&json!({"a": 1, "b": 2})),
            );
            let base = case.fx.base();
            match broken {
                Broken::Holds(bytes) => fs::write(&base, bytes).unwrap(),
                Broken::NoReadPermission => {
                    fs::set_permissions(&base, fs::Permissions::from_mode(0o000)).unwrap();
                    if fs::read(&base).is_ok() {
                        // Running as root, which reads it anyway.
                        continue;
                    }
                }
            }

            let out = case.run(&[]);

            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{format:?} {why}: {stderr}");
            assert_eq!(case.written(), json!({"a": 1, "b": 2}), "{format:?} {why}");
            assert!(
                stderr.starts_with(
                    "config-graft: warning: BASE cannot be used, so this run reconciles \
                     without it and prunes nothing: "
                ),
                "{format:?} {why}: {stderr}"
            );
            assert!(
                stderr.contains(base.to_str().unwrap()) && stderr.contains(why),
                "{format:?} {why}: {stderr}"
            );
        }
    }
}

#[test]
fn a_nested_mapping_merges_key_by_key() {
    writes(
        &json!({"s": {"x": 1, "app": 2, "gone": 1}, "top": 1}),
        &json!({"s": {"x": 3, "y": 4}}),
        Some(&json!({"s": {"x": 1, "gone": 1}})),
        &[],
        &json!({"s": {"x": 3, "app": 2, "y": 4}, "top": 1}),
    );
}

#[test]
fn arrays_merge_three_way() {
    // TARGET holds `4`, which the user added since BASE, and DESIRED dropped `1`
    // and added `3`; without BASE every element is an insertion, so nothing is
    // pruned.
    let target = json!({"l": [1, 2, 4]});
    let desired = json!({"l": [2, 3]});
    let base = json!({"l": [1, 2]});
    writes(
        &target,
        &desired,
        Some(&base),
        &[],
        &json!({"l": [2, 4, 3]}),
    );
    writes(&target, &desired, None, &[], &json!({"l": [1, 2, 4, 3]}));
}

#[test]
fn a_list_with_repeats_is_taken_whole_from_the_side_that_changed_it() {
    let color = |list: [i64; 3]| json!({"color": list});
    let declared = color([0, 0, 0]);
    for (target, desired, base, expected) in [
        // Nobody, only DESIRED, only the app.
        (&declared, &declared, Some(&declared), &declared),
        (
            &declared,
            &color([0, 0, 1]),
            Some(&declared),
            &color([0, 0, 1]),
        ),
        (
            &color([255, 0, 0]),
            &declared,
            Some(&declared),
            &color([255, 0, 0]),
        ),
        // A first apply, over a key TARGET lacks or one that holds an empty list.
        (&json!({}), &declared, None, &declared),
        (&json!({"color": []}), &declared, None, &declared),
        // The key deleted from a file that BASE says held it.
        (&json!({}), &declared, Some(&declared), &declared),
    ] {
        writes(target, desired, base, &[], expected);
        for next_base in [base, Some(desired)] {
            writes(expected, desired, next_base, &["--check"], expected);
        }
    }
}

#[test]
fn records_declared_under_one_key_all_stay() {
    let declared = json!({"s": [{"name": "web", "a": 1}, {"name": "web", "b": 2}]});
    writes(
        &json!({}),
        &declared,
        None,
        &["--merge-key=name"],
        &declared,
    );
    writes(
        &json!({"s": [{"name": "web", "a": 1, "app": 1}, {"name": "web", "b": 2}]}),
        &declared,
        Some(&declared),
        &["--merge-key=name"],
        &json!({"s": [{"name": "web", "a": 1, "app": 1}, {"name": "web", "b": 2}]}),
    );
}

#[test]
fn a_merge_key_matches_records_by_field() {
    // `a` is matched by its key and its fields merge (`up` is the app's), `b` is
    // pruned, `c` is unchanged and `app` is the app's own record.
    writes(
        &json!({"s": [
            {"n": "a", "v": 1, "up": true},
            {"n": "b", "v": 2},
            {"n": "c"},
            {"n": "app", "v": 9}
        ]}),
        &json!({"s": [{"n": "a", "v": 3}, {"n": "c"}]}),
        Some(&json!({"s": [{"n": "a", "v": 1}, {"n": "b", "v": 2}, {"n": "c"}]})),
        &["--merge-key", "n"],
        &json!({"s": [{"n": "a", "v": 3, "up": true}, {"n": "c"}, {"n": "app", "v": 9}]}),
    );
}

/// A key holding what a path splits at, written in quotes: as a list's key and as the
/// field its records are matched by, each alone and as `--diff` prints it for `--keep`.
#[test]
fn a_quoted_key_names_a_key_that_holds_what_splits_a_path() {
    for format in FORMATS {
        let odd = format!("a{}b=c, \"d", format.sep());
        let quoted = Value::from(odd.as_str()).to_string();
        let doc = |v: i64, app: bool| {
            let mut record = json!({ &odd: 1, "m": { &odd: 1 }, "v": v });
            if app {
                record["app"] = json!(true);
            }
            json!({"in": {&odd: [record]}})
        };
        let path = format!("in{}{quoted}", format.sep());
        for spec in [
            quoted.clone(),
            format!("{path}={quoted}"),
            format!("{path}=m{}{quoted}", format.sep()),
        ] {
            let case = Case::new(format, Some(&doc(1, true)), &doc(2, false), None);
            case.applies(&["--merge-key", &spec]);
            assert_eq!(case.written(), doc(2, true), "{format:?} {spec}");
        }

        let held = json!({"in": {&odd: 1, "drop": 1}, "a": 1});
        let case = Case::new(format, Some(&held), &json!({"a": 1}), Some(&held));
        let diff = String::from_utf8(case.run(&["--diff", "--check"]).stdout).unwrap();
        assert!(
            diff.contains(&format!("- {path} = 1\n")),
            "{format:?}: {diff}"
        );
        case.applies(&["--keep", &path]);
        assert_eq!(
            case.written(),
            json!({"in": {&odd: 1}, "a": 1}),
            "{format:?}"
        );
    }
}

/// [`writes`] under one `--merge-key`, `spec` written with `.`.
fn writes_keyed(target: &Value, desired: &Value, base: Option<&Value>, spec: &str, want: &Value) {
    for format in FORMATS {
        let case = Case::new(format, Some(target), desired, base);
        case.applies(&[&format.merge_key(spec)]);
        assert_eq!(&case.written(), want, "{format:?} {spec}");
    }
}

#[test]
fn a_merge_key_matches_records_by_a_nested_field() {
    // As the top-level key does: `a` merges field by field, beside the key too,
    // `b` is pruned and `app` is the app's own record.
    let target = json!({"in": {"s": [
        {"m": {"id": {"n": "a"}, "seen": 9}, "v": 1, "up": true},
        {"m": {"id": {"n": "b"}}, "v": 2},
        {"m": {"id": {"n": "app"}}, "v": 9}
    ]}});
    let desired = json!({"in": {"s": [{"m": {"id": {"n": "a"}, "mine": 1}, "v": 3}]}});
    let base = json!({"in": {"s": [
        {"m": {"id": {"n": "a"}}, "v": 1},
        {"m": {"id": {"n": "b"}}, "v": 2}
    ]}});
    let merged = json!({"in": {"s": [
        {"m": {"id": {"n": "a"}, "seen": 9, "mine": 1}, "v": 3, "up": true},
        {"m": {"id": {"n": "app"}}, "v": 9}
    ]}});
    for spec in ["m.id.n", "in.s=m.id.n", "in.s= m . id . n ", "x,m.x,m.id.n"] {
        writes_keyed(&target, &desired, Some(&base), spec, &merged);
    }
}

#[test]
fn a_merge_key_candidate_can_be_nested_or_not_and_the_first_present_wins() {
    // `a` carries both fields and is matched by the nested one, though its `g`
    // changed; `spacer` carries only `g`.
    writes_keyed(
        &json!({"s": [
            {"g": 1, "t": {"id": "a"}, "label": "A"},
            {"g": 2, "kind": "spacer", "w": 5}
        ]}),
        &json!({"s": [{"g": 7, "t": {"id": "a"}}, {"g": 2, "kind": "gap"}]}),
        None,
        "s=t.id,g",
        &json!({"s": [
            {"g": 7, "t": {"id": "a"}, "label": "A"},
            {"g": 2, "kind": "gap", "w": 5}
        ]}),
    );
}

#[test]
fn a_nested_merge_key_is_reached_through_mappings_only() {
    // One element lacking the field, by a missing step, a scalar or a list on the
    // way, leaves the whole array matched by value.
    for other in [
        json!({"x": 1}),
        json!({"m": {"x": 1}}),
        json!({"m": "n"}),
        json!({"m": [{"n": "b"}]}),
    ] {
        let edited = json!({"m": {"n": "a"}, "v": 1});
        let declared = json!({"m": {"n": "a"}, "v": 2});
        writes_keyed(
            &json!({"s": [edited, other]}),
            &json!({"s": [declared]}),
            None,
            "s=m.n",
            &json!({"s": [edited, other, declared]}),
        );
    }
}

#[test]
fn a_scope_inside_a_record_takes_a_nested_merge_key() {
    let doc = |v: i64| json!({"s": [{"m": {"n": "a"}, "p": {"l": [{"k": {"id": 1}, "v": v}]}}]});
    for format in FORMATS {
        let case = Case::new(format, Some(&doc(1)), &doc(2), None);
        case.applies(&[&format.merge_key("s=m.n"), &format.merge_key("p.l=k.id")]);
        assert_eq!(case.written(), doc(2), "{format:?}");
    }
}

#[test]
fn a_diagnostic_joins_a_nested_merge_key_with_the_separator() {
    let record = |tags: Value| json!({"m": {"n": "a"}, "tags": tags});
    for format in FORMATS {
        let case = Case::new(
            format,
            Some(&json!({"s": [record(json!(["x", "y"])), record(json!([]))]})),
            &json!({"s": [record(json!(["y", "x"])), {"m": {"n": "b"}}]}),
            None,
        );
        let out = case.run(&[&format.merge_key("m.n")]);
        assert!(out.status.success(), "{format:?}: {out:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        let sep = format.sep();
        for named in [
            format!("array `s[m{sep}n=\"a\"]{sep}tags` had a contradictory reorder"),
            format!("array `s` in TARGET holds [m{sep}n=\"a\"] 2 times"),
        ] {
            assert!(err.contains(&named), "{format:?}: {err}");
        }
    }
}

/// Stderr of a run in `format` under `specs`, each written with `.`, which must
/// exit as it would without a warning.
fn keyed_stderr(
    format: Format,
    target: Option<&Value>,
    desired: &Value,
    base: Option<&Value>,
    specs: &[&str],
) -> String {
    let case = Case::new(format, target, desired, base);
    let specs: Vec<String> = specs.iter().map(|spec| format.merge_key(spec)).collect();
    let mut flags: Vec<&str> = specs.iter().map(String::as_str).collect();
    let stdout = case.run(&[&flags[..], &["--stdout"]].concat());
    let out = case.run(&flags);
    assert!(out.status.success(), "{format:?} {specs:?}: {out:?}");
    assert_eq!(stdout.stderr, out.stderr, "{format:?} {specs:?}");
    // What the run wrote is what a second one wants, so `--check` has nothing to do
    // and says the same.
    if !out.stderr.is_empty() {
        flags.push("--check");
        let check = case.run(&flags);
        assert_eq!(check.status.code(), Some(0), "{format:?}: {check:?}");
        assert_eq!(check.stderr, out.stderr, "{format:?} {specs:?}");
    }
    String::from_utf8(out.stderr).unwrap()
}

/// The warning for the scope `scope`, whose array at `at` holds no element carrying
/// any of `fields`; all three written with `.`.
fn uncarried(format: Format, scope: &str, at: &str, fields: &str) -> String {
    let [scope, at, fields] = [scope, at, fields].map(|path| path.replace('.', format.sep()));
    format!(
        "config-graft: warning: --merge-key scope `{scope}`: no element of the array \
         `{at}` in TARGET or DESIRED carries `{fields}`, so they are matched by whole \
         value\n"
    )
}

#[test]
fn a_scoped_merge_key_no_element_carries_is_reported() {
    let target = json!({"in": {"s": [{"m": {"n": "a"}, "v": 1}]}});
    let desired = json!({"in": {"s": [{"m": {"n": "a"}, "v": 2}]}});
    for format in FORMATS {
        // A misspelt nested field, a misspelt plain one, and two candidates. BASE's
        // elements decide nothing about the match, so its carrying one is no help.
        let base = json!({"in": {"s": [{"m": {"nn": "a"}}]}});
        for (spec, fields) in [
            ("in.s=m.nn", "m.nn"),
            ("in.s=nn", "nn"),
            ("in.s= m . nn ,k", "m.nn,k"),
        ] {
            assert_eq!(
                keyed_stderr(format, Some(&target), &desired, Some(&base), &[spec]),
                uncarried(format, "in.s", "in.s", fields),
                "{format:?} {spec}"
            );
        }
        // A key that holds what splits a spec is named in quotes, as it is written.
        let quoted = format!("\"n{}x\",\"a,b\"", format.sep());
        let case = Case::new(format, Some(&target), &desired, None);
        let out = case.run(&[&format!("--merge-key=in{}s={quoted}", format.sep())]);
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            uncarried(format, "in.s", "in.s", &quoted),
            "{format:?}"
        );
        // A list only DESIRED holds, on the run that adds it, and one of values
        // that are no records.
        assert_eq!(
            keyed_stderr(format, None, &desired, None, &["in.s=nn"]),
            uncarried(format, "in.s", "in.s", "nn"),
            "{format:?}"
        );
        assert_eq!(
            keyed_stderr(
                format,
                Some(&json!({"l": []})),
                &json!({"l": [1, 2]}),
                None,
                &["l=id"]
            ),
            uncarried(format, "l", "l", "id"),
            "{format:?}"
        );
    }
}

#[test]
fn a_merge_key_is_not_reported_where_it_says_nothing_or_some_element_carries_it() {
    let one = |record: Value| json!({"s": [record]});
    let (a, b) = (one(json!({"n": "a"})), one(json!({"o": "b"})));
    let empty = json!({"s": []});
    for format in FORMATS {
        for (target, desired, spec) in [
            // A bare field applies to every list, so it need not fit each.
            (&a, &a, "x.y"),
            (&empty, &empty, "s=x"),
            // One element carries it, on either side.
            (&a, &b, "s=n"),
            (&b, &a, "s=n"),
            // Only the app holds the list, so nothing is matched in it.
            (&a, &json!({"t": 1}), "s=x"),
        ] {
            assert_eq!(
                keyed_stderr(format, Some(target), desired, None, &[spec]),
                "",
                "{format:?} {spec}: {target} {desired}"
            );
        }
    }
}

#[test]
fn a_merge_key_no_element_carries_is_reported_once_for_each_list_in_a_record() {
    let server = |name: &str, ports: Value| json!({"n": name, "p": ports});
    let target = json!({"s": [
        server("a", json!([{"id": 1, "v": 1}])),
        server("b", json!([{"port": 3}])),
        server("app", json!([{"id": 5}]))
    ]});
    let desired = json!({"s": [
        server("a", json!([{"id": 1, "v": 2}])),
        server("b", json!([{"id": 4}])),
        server("new", json!([{"id": 6}]))
    ]});
    for format in FORMATS {
        let in_record = |name: &str| uncarried(format, "p", &format!("s[n=\"{name}\"].p"), "port");
        assert_eq!(
            keyed_stderr(format, Some(&target), &desired, None, &["s=n", "p=port"]),
            in_record("a") + &in_record("new"),
            "{format:?}"
        );
        // Records DESIRED holds under one key are named alike, so their lists are
        // reported once.
        let twice =
            json!({"s": [server("a", json!([{"id": 1}])), server("a", json!([{"id": 2}]))]});
        let err = keyed_stderr(format, None, &twice, None, &["s=n", "p=port"]);
        assert_eq!(err.matches("no element of the array").count(), 1, "{err}");
        // Matched by whole value, a record is not a place a scope starts, so only
        // the outer key is at fault.
        assert_eq!(
            keyed_stderr(format, Some(&target), &desired, None, &["s=nn", "p=port"]),
            uncarried(format, "s", "s", "nn"),
            "{format:?}"
        );
    }
}

/// A scope in a keyed record names a list in each, so past five they are counted, for
/// each scope apart.
#[test]
fn a_merge_key_no_element_carries_is_named_for_five_lists_and_counted_past_them() {
    for (records, rest) in [
        (5, None),
        (6, Some("1 further array")),
        (8, Some("3 further arrays")),
    ] {
        let records: Vec<Value> = (0..records)
            .map(|n| json!({"n": n.to_string(), "p": [{"id": n}], "q": [{"id": n}]}))
            .collect();
        let doc = json!({"s": records});
        for format in FORMATS {
            let expected: String = ["p", "q"]
                .iter()
                .map(|scope| {
                    let named: String = (0..5)
                        .map(|n| uncarried(format, scope, &format!("s[n=\"{n}\"].{scope}"), "x"))
                        .collect();
                    let counted = rest.map_or_else(String::new, |rest| {
                        format!(
                            "config-graft: warning: --merge-key scope `{scope}`: no element \
                             of {rest} it names carries `x` either\n"
                        )
                    });
                    named + &counted
                })
                .collect();
            assert_eq!(
                keyed_stderr(format, None, &doc, None, &["s=n", "p=x", "q=x"]),
                expected,
                "{format:?}"
            );
        }
    }
}

#[test]
fn a_merge_key_is_reported_as_naming_no_list_or_no_element_never_both() {
    let doc = json!({"s": [{"n": "a"}]});
    for format in FORMATS {
        let err = keyed_stderr(format, Some(&doc), &doc, None, &["t=x"]);
        assert!(
            err.contains("scope `t` names no array"),
            "{format:?}: {err}"
        );
        assert_eq!(err.lines().count(), 1, "{format:?}: {err}");
        let err = keyed_stderr(format, Some(&doc), &doc, None, &["s=x"]);
        assert_eq!(err, uncarried(format, "s", "s", "x"), "{format:?}");
    }
}

#[test]
fn a_merge_key_record_dropped_from_desired_is_kept_once_the_app_edited_it() {
    writes(
        &json!({"s": [{"n": "a", "v": 1}, {"n": "b", "v": 5}]}),
        &json!({"s": [{"n": "a", "v": 1}]}),
        Some(&json!({"s": [{"n": "a", "v": 1}, {"n": "b", "v": 2}]})),
        &["--merge-key", "n"],
        &json!({"s": [{"n": "a", "v": 1}, {"n": "b", "v": 5}]}),
    );
}

#[test]
fn target_keys_keep_their_order_and_new_keys_follow_in_desired_order() {
    let keys = |map: &Value| -> Vec<String> { map.as_object().unwrap().keys().cloned().collect() };
    for format in FORMATS {
        let case = Case::new(
            format,
            Some(&json!({"c": 1, "b": 2, "t": {"z": 1, "y": 2}})),
            // New keys out of alphabetical order at both levels, so a writer that
            // sorted what it appends would fail.
            &json!({"q": 3, "b": 4, "t": {"x": 3, "w": 4}, "a": 5}),
            None,
        );
        case.applies(&[]);
        let written = case.written();
        // TOML keeps `[t]` in place too, but a `[table]` section always follows
        // the plain keys, so the new plain keys go before it.
        let top = match format {
            Format::Toml => ["c", "b", "q", "a", "t"],
            _ => ["c", "b", "t", "q", "a"],
        };
        assert_eq!(keys(&written), top, "{format:?}");
        assert_eq!(keys(&written["t"]), ["z", "y", "x", "w"], "{format:?}");
        assert_eq!(
            written,
            json!({"c": 1, "b": 4, "t": {"z": 1, "y": 2, "x": 3, "w": 4}, "q": 3, "a": 5}),
            "{format:?}"
        );
    }
}

#[test]
fn a_key_whose_value_becomes_an_object_keeps_its_place() {
    let after = json!({"first": 0, "a": {"x": 1}, "last": 2});
    for before in [json!(5), json!([5, 6]), json!("s")] {
        let target = json!({"first": 0, "a": before, "last": 2});
        for base in [None, Some(json!({"a": before}))] {
            for format in FORMATS {
                let case = Case::new(
                    format,
                    Some(&target),
                    &json!({"a": {"x": 1}}),
                    base.as_ref(),
                );
                case.applies(&[]);
                assert_eq!(case.written(), after, "{format:?} {before}");
                let keys: Vec<String> = case
                    .written()
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect();
                assert_eq!(keys, ["first", "a", "last"], "{format:?} {before} {base:?}");
            }
        }
    }
}

#[test]
fn an_absent_target_is_created_with_its_parent_directories() {
    for format in FORMATS {
        let case = Case::new(format, None, &json!({"a": 1, "s": {"b": true}}), None);
        let target = case
            .fx
            .dir()
            .join("nested/dir")
            .join(case.fx.target().file_name().unwrap());
        let desired = case.fx.desired();
        let out = run(&[
            format.subcommand(),
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
        ]);
        assert!(out.status.success(), "{format:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{format:?}: {out:?}");
        let written = format.decode(&fs::read(&target).unwrap());
        assert_eq!(written, json!({"a": 1, "s": {"b": true}}), "{format:?}");
    }
}

#[test]
fn an_empty_target_file_is_a_first_apply() {
    for format in FORMATS {
        let case = Case::new(format, None, &json!({"a": 1}), None);
        fs::write(case.fx.target(), "").unwrap();
        case.applies(&[]);
        assert_eq!(case.written(), json!({"a": 1}), "{format:?}");
    }
}

#[test]
fn a_target_of_whitespace_alone_is_a_first_apply() {
    for format in FORMATS {
        let case = Case::new(format, None, &json!({"a": 1}), None);
        fs::write(case.fx.target(), " \t\r\n\n").unwrap();
        case.applies(&[]);
        assert_eq!(case.written(), json!({"a": 1}), "{format:?}");
    }
}

#[test]
fn a_target_holding_a_form_feed_is_refused_not_a_first_apply() {
    for format in FORMATS {
        for content in ["\x0c", "\n\x0c\n"] {
            let case = Case::new(format, None, &json!({"a": 1}), None);
            fs::write(case.fx.target(), content).unwrap();
            for flags in [&["--check"][..], &[]] {
                let out = case.run(flags);
                assert_eq!(
                    out.status.code(),
                    Some(1),
                    "{format:?} {content:?}: {out:?}"
                );
                assert_eq!(case.target_bytes(), content.as_bytes(), "{format:?}");
            }
        }
    }
}

#[test]
fn an_empty_desired_prunes_the_managed_keys_and_keeps_the_rest() {
    writes(
        &json!({"managed": 1, "edited": 9, "app": 2}),
        &json!({}),
        Some(&json!({"managed": 1, "edited": 5})),
        &[],
        &json!({"edited": 9, "app": 2}),
    );
}

#[test]
fn check_reports_a_pending_change_writes_nothing_and_settles_after_an_apply() {
    for format in FORMATS {
        let case = Case::new(
            format,
            Some(&json!({"a": 1, "app": true})),
            &json!({"a": 2}),
            None,
        );
        let before = case.target_bytes();
        let pending = case.run(&["--check"]);
        assert_eq!(pending.status.code(), Some(3), "{format:?}: {pending:?}");
        assert!(pending.stdout.is_empty(), "{format:?}: {pending:?}");
        assert!(pending.stderr.is_empty(), "{format:?}: {pending:?}");
        assert_eq!(case.target_bytes(), before, "{format:?}: --check wrote");

        case.applies(&[]);
        let written = case.target_bytes();
        assert_eq!(case.written(), json!({"a": 2, "app": true}), "{format:?}");
        case.applies(&[]);
        assert_eq!(
            case.target_bytes(),
            written,
            "{format:?}: a second apply rewrote"
        );
        let settled = case.run(&["--check"]);
        assert_eq!(settled.status.code(), Some(0), "{format:?}: {settled:?}");
    }
}

#[test]
fn diff_prints_each_change_and_nothing_once_applied() {
    for format in FORMATS {
        let case = Case::new(
            format,
            Some(&json!({"a": 1, "b": 1, "s": {"x": 1}, "app": true})),
            &json!({"a": 2, "c": 3, "s": {"x": 2}}),
            Some(&json!({"b": 1})),
        );
        let out = case.applies(&["--diff"]);
        let sep = format.sep();
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("~ a: 1 => 2\n- b = 1\n+ c = 3\n~ s{sep}x: 1 => 2\n"),
            "{format:?}"
        );
        assert_eq!(
            case.written(),
            json!({"a": 2, "s": {"x": 2}, "app": true, "c": 3}),
            "{format:?}"
        );
        let again = case.applies(&["--diff"]);
        assert!(again.stdout.is_empty(), "{format:?}: {again:?}");
    }
}

/// Run `case` with `--diff --check`, then apply it, and return the diff: the
/// change is pending until the apply and gone after it.
fn diff_then_apply(case: &Case) -> String {
    let format = case.format;
    let pending = case.run(&["--diff", "--check"]);
    assert_eq!(pending.status.code(), Some(3), "{format:?}: {pending:?}");
    case.applies(&[]);
    let settled = case.run(&["--check"]);
    assert_eq!(settled.status.code(), Some(0), "{format:?}: {settled:?}");
    String::from_utf8(pending.stdout).unwrap()
}

#[test]
fn diff_shows_an_empty_mapping_added() {
    for format in FORMATS {
        let case = Case::new(
            format,
            Some(&json!({"app": true})),
            &json!({"a": {}, "b": {"c": {}}}),
            None,
        );
        let sep = format.sep();
        assert_eq!(
            diff_then_apply(&case),
            format!("+ a = {{}}\n+ b{sep}c = {{}}\n"),
            "{format:?}"
        );
        assert_eq!(
            case.written(),
            json!({"app": true, "a": {}, "b": {"c": {}}}),
            "{format:?}"
        );
    }
}

#[test]
fn diff_lists_a_value_that_becomes_an_object_and_back_once() {
    let (scalar, object) = (json!({"a": 5}), json!({"a": {"x": 1, "y": {}}}));
    for format in FORMATS {
        let sep = format.sep();
        let into = Case::new(format, Some(&scalar), &object, None);
        assert_eq!(
            diff_then_apply(&into),
            format!("- a = 5\n+ a{sep}x = 1\n+ a{sep}y = {{}}\n"),
            "{format:?}"
        );
        let back = Case::new(format, Some(&object), &scalar, None);
        assert_eq!(
            diff_then_apply(&back),
            format!("+ a = 5\n- a{sep}x = 1\n- a{sep}y = {{}}\n"),
            "{format:?}"
        );
    }
}

/// `-0.0` and `0.0` are different values, so a declared negative zero replaces
/// the zero TARGET holds and an array holds both, each keeping its sign.
#[test]
fn a_negative_zero_is_a_value_of_its_own() {
    let positive_zero = Some(0.0f64.to_bits());
    let negative_zero = Some((-0.0f64).to_bits());
    let bits = |value: &Value| value.is_f64().then(|| value.as_f64().unwrap().to_bits());
    for format in FORMATS {
        let replaced = Case::new(
            format,
            Some(&json!({"z": 0.0, "app": true})),
            &json!({"z": -0.0}),
            None,
        );
        assert_eq!(
            diff_then_apply(&replaced),
            "~ z: 0.0 => -0.0\n",
            "{format:?}"
        );
        let written = replaced.written();
        assert_eq!(bits(&written["z"]), negative_zero, "{format:?}: {written}");
        assert_eq!(written["app"], json!(true), "{format:?}");

        let members = Case::new(
            format,
            Some(&json!({"a": [0.0]})),
            &json!({"a": [-0.0]}),
            None,
        );
        assert_eq!(
            diff_then_apply(&members),
            "~ a: [0.0] => [0.0,-0.0]\n",
            "{format:?}"
        );
        let written = members.written();
        let zeros: Vec<Option<u64>> = written["a"].as_array().unwrap().iter().map(bits).collect();
        assert_eq!(
            zeros,
            [positive_zero, negative_zero],
            "{format:?}: {written}"
        );
    }
}

#[test]
fn stdout_prints_the_result_and_leaves_target_alone() {
    for format in FORMATS {
        let case = Case::new(
            format,
            Some(&json!({"a": 1, "app": true})),
            &json!({"a": 2}),
            None,
        );
        let before = case.target_bytes();
        let out = case.applies(&["--stdout"]);
        assert_eq!(
            format.decode(&out.stdout),
            json!({"a": 2, "app": true}),
            "{format:?}"
        );
        assert_eq!(case.target_bytes(), before, "{format:?}: --stdout wrote");
    }
}

#[test]
fn a_rewrite_keeps_the_target_mode() {
    for format in FORMATS {
        let case = Case::new(format, Some(&json!({"a": 1})), &json!({"a": 2}), None);
        fs::set_permissions(case.fx.target(), fs::Permissions::from_mode(0o640)).unwrap();
        case.applies(&[]);
        let mode = fs::metadata(case.fx.target()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640, "{format:?}");
        assert_eq!(case.written(), json!({"a": 2}), "{format:?}");
    }
}

/// Run `case` under `umask`, which must succeed without a word on stderr. The umask
/// is set in a shell around the binary alone: the test process's own is shared by
/// every test thread.
fn applies_under_umask(case: &Case, umask: &str) {
    let (target, desired) = (case.fx.target(), case.fx.desired());
    let out = Command::new("sh")
        .args(["-c", &format!("umask {umask} && exec \"$0\" \"$@\"")])
        .arg(common::BIN)
        .arg(case.format.subcommand())
        .args([&target, &desired])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{:?} umask {umask}: {out:?}",
        case.format
    );
    assert!(
        out.stderr.is_empty(),
        "{:?} umask {umask}: {out:?}",
        case.format
    );
}

#[test]
fn a_new_target_takes_the_umask_and_a_rewrite_ignores_it() {
    let mode_of =
        |case: &Case| fs::metadata(case.fx.target()).unwrap().permissions().mode() & 0o7777;
    for format in FORMATS {
        for (umask, created) in [("077", 0o600), ("022", 0o644), ("002", 0o664)] {
            let case = Case::new(format, None, &json!({"a": 1}), None);
            applies_under_umask(&case, umask);
            assert_eq!(mode_of(&case), created, "{format:?} umask {umask}");
            assert_eq!(case.written(), json!({"a": 1}), "{format:?}");
        }

        let case = Case::new(format, Some(&json!({"a": 1})), &json!({"a": 2}), None);
        fs::set_permissions(case.fx.target(), fs::Permissions::from_mode(0o664)).unwrap();
        applies_under_umask(&case, "077");
        assert_eq!(mode_of(&case), 0o664, "{format:?}");
        assert_eq!(case.written(), json!({"a": 2}), "{format:?}");
    }
}

#[test]
fn a_duplicate_in_a_target_array_warns_without_failing() {
    // A string is named quoted, as `--diff` shows it, in every format.
    for (repeated, added, named) in [(json!(1), json!(2), "1"), (json!("x"), json!("y"), "\"x\"")] {
        for format in FORMATS {
            let case = Case::new(
                format,
                Some(&json!({"l": [repeated, repeated]})),
                &json!({"l": [added]}),
                None,
            );
            for (flags, code) in [(&["--check"][..], 3), (&["--stdout"], 0), (&[], 0)] {
                let out = case.run(flags);
                assert_eq!(
                    out.status.code(),
                    Some(code),
                    "{format:?} {flags:?}: {out:?}"
                );
                assert_eq!(
                    String::from_utf8(out.stderr).unwrap(),
                    format!(
                        "config-graft: warning: array `l` in TARGET holds {named} 2 times; \
                         TARGET and DESIRED both differ from BASE here, so the merge keeps \
                         one of them\n"
                    ),
                    "{format:?} {flags:?}"
                );
            }
            assert_eq!(
                case.written(),
                json!({"l": [repeated, added]}),
                "{format:?}"
            );
        }
    }
}

#[test]
fn an_unparseable_target_is_refused_and_left_as_it_was() {
    for format in FORMATS {
        let case = Case::new(format, None, &json!({"a": 1}), None);
        fs::write(case.fx.target(), format.invalid()).unwrap();
        let out = case.run(&[]);
        assert_eq!(out.status.code(), Some(1), "{format:?}: {out:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            err.contains(&format!("exists but is not valid {}", format.name())),
            "{format:?}: {err}"
        );
        assert!(
            err.contains("refusing to treat it as empty"),
            "{format:?}: {err}"
        );
        assert_eq!(case.target_bytes(), format.invalid(), "{format:?}");
    }
}

#[test]
fn a_target_whose_root_is_not_a_mapping_is_refused() {
    for format in FORMATS {
        let Some(array) = format.array_root() else {
            continue;
        };
        let case = Case::new(format, None, &json!({"a": 1}), None);
        fs::write(case.fx.target(), &array).unwrap();
        let out = case.run(&[]);
        assert_eq!(out.status.code(), Some(1), "{format:?}: {out:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        let refusal = format!(
            "is valid {} but its root is not {}",
            format.name(),
            format.mapping()
        );
        assert!(err.contains(&refusal), "{format:?}: {err}");
        assert!(!err.contains("not valid"), "{format:?}: {err}");
        assert_eq!(case.target_bytes(), array, "{format:?}");
    }
}

#[test]
fn an_unparseable_desired_is_named_and_writes_nothing() {
    for format in FORMATS {
        let case = Case::new(format, Some(&json!({"a": 1})), &json!({}), None);
        fs::write(case.fx.desired(), format.invalid()).unwrap();
        let before = case.target_bytes();
        let out = case.run(&[]);
        assert_eq!(out.status.code(), Some(1), "{format:?}: {out:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            err.contains("DESIRED at") && err.contains(&format!("is not valid {}", format.name())),
            "{format:?}: {err}"
        );
        assert_eq!(case.target_bytes(), before, "{format:?}");
    }
}

#[test]
fn a_desired_whose_root_is_not_a_mapping_is_refused() {
    for format in FORMATS {
        let Some(array) = format.array_root() else {
            continue;
        };
        let case = Case::new(format, Some(&json!({"a": 1})), &json!({}), None);
        fs::write(case.fx.desired(), &array).unwrap();
        let before = case.target_bytes();
        let out = case.run(&[]);
        assert_eq!(out.status.code(), Some(1), "{format:?}: {out:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        let refusal = format!("DESIRED must be {}", format.root());
        assert!(err.contains(&refusal), "{format:?}: {err}");
        assert_eq!(case.target_bytes(), before, "{format:?}");
    }
}

#[test]
fn usage_errors_exit_two_and_write_nothing() {
    for format in FORMATS {
        let case = Case::new(format, None, &json!({"a": 1}), Some(&json!({})));
        let (target, desired, base) = (case.fx.target(), case.fx.desired(), case.fx.base());
        let [target, desired, base] = [&target, &desired, &base].map(|p| p.to_str().unwrap());
        let name = format.subcommand();
        let indent = ["--indent", "4"];
        let plist_format = ["--plist-format", "xml"];
        let mut refused = vec![
            vec![name],
            vec![name, target],
            vec![name, "--base", base, target, desired, base],
            vec![name, "--array-strategy", "merge", target, desired],
            vec![name, "--array-strategy", "replace", target, desired],
            vec![name, "--merge-key", "xs=", target, desired],
            vec![name, "--merge-key", ",", target, desired],
            vec![name, "--merge-key", "=id", target, desired],
            vec![name, "--keep", "", target, desired],
            vec![name, "--keep", format.sep(), target, desired],
        ];
        let empty_key = format!("{}=id", format.sep());
        refused.push(vec![name, "--merge-key", &empty_key, target, desired]);
        let empty_last_key = format!("a{}", format.sep());
        refused.push(vec![name, "--keep", &empty_last_key, target, desired]);
        for malformed in [r#""a"#, r#""a\x""#, r#""a"b"#] {
            refused.push(vec![name, "--merge-key", malformed, target, desired]);
            refused.push(vec![name, "--keep", malformed, target, desired]);
        }
        refused.push(vec![name, "--merge-key", &empty_last_key, target, desired]);
        if !matches!(format, Format::Json) {
            refused.push([&[name][..], &indent, &[target, desired]].concat());
        }
        if !matches!(format, Format::Plist) {
            refused.push([&[name][..], &plist_format, &[target, desired]].concat());
        }
        for args in refused {
            let out = run(&args);
            assert_eq!(out.status.code(), Some(2), "{format:?} {args:?}: {out:?}");
            assert!(
                !case.fx.target().exists(),
                "{format:?} {args:?} wrote TARGET"
            );
        }
    }
}
