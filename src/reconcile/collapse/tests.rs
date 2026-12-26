use super::*;
use crate::format::json::JsonLeaf;
use crate::format::plist::PlistLeaf;
use crate::format::{Format, Plist, PlistFormat};
use crate::reconcile::MergeKeys;

fn rendered_normalization_warnings(count: i64) -> Vec<String> {
    let rewritten: Vec<Normalized<JsonLeaf>> = (0..count)
        .map(|i| {
            let mut path = DiagnosticPath::new();
            path.prepend(Step::Key(format!("k{i}")));
            Normalized {
                path,
                original: Node::Leaf(JsonLeaf::Int(i)),
                value: Node::Leaf(JsonLeaf::Int(0)),
                because: if i == 5 {
                    "the sixth"
                } else {
                    "an earlier one"
                },
            }
        })
        .collect();
    normalization_warnings(&rewritten, Source::Target)
        .iter()
        .map(|warning| warning.render("."))
        .collect()
}

#[test]
fn normalization_warnings_show_five_then_summarise_the_rest() {
    let per_value_lines: Vec<String> = (0..5)
        .map(|i| format!("`k{i}` in TARGET: {i} was read as 0 because an earlier one"))
        .collect();
    assert_eq!(rendered_normalization_warnings(5), per_value_lines);

    let six = rendered_normalization_warnings(6);
    assert_eq!(six[..5], per_value_lines);
    assert_eq!(
        six[5..],
        ["1 further values in TARGET were read the same way because the sixth"]
    );

    let seven = rendered_normalization_warnings(7);
    assert_eq!(seven[..5], per_value_lines);
    assert_eq!(
        seven[5..],
        ["2 further values in TARGET were read the same way because the sixth"]
    );
}

#[test]
fn rewrite_reasons_give_the_first_record_under_each_array() {
    let key = |name: &str| Step::Key(name.to_string());
    let record = |path: Vec<Step>, because| Normalized {
        path: path.into_iter().collect(),
        original: Node::Leaf(JsonLeaf::Int(1)),
        value: Node::Leaf(JsonLeaf::Int(0)),
        because,
    };
    let rewritten = [
        record(vec![key("a"), Step::Index(0), key("d")], "first under a"),
        record(vec![key("a"), Step::Index(1), key("d")], "second under a"),
        record(
            vec![key("a"), Step::Index(1), key("sub"), Step::Index(0)],
            "first under a[1].sub",
        ),
    ];
    let reasons = RewriteReasons::new(&rewritten);
    assert_eq!(reasons.under(&[key("a")]), Some("first under a"));
    assert_eq!(
        reasons.under(&[key("a"), Step::Index(1), key("sub")]),
        Some("first under a[1].sub")
    );
    assert_eq!(reasons.under(&[key("b")]), None);
}

#[test]
fn a_duplicate_is_reported_only_while_more_were_held_than_kept() {
    let duplicate = |held, kept| Warning {
        path: DiagnosticPath::new(),
        kind: WarningKind::DuplicateCollapsed {
            source: Source::Target,
            matched: Node::Leaf(JsonLeaf::Int(1)),
            key: None,
            held,
            kept,
        },
    };
    let mut warnings = vec![duplicate(1, 0), duplicate(2, 2), duplicate(2, 1)];
    discount_manufactured_repeats(&mut warnings, &[]);
    let left: Vec<(usize, usize)> = warnings
        .iter()
        .map(|warning| match warning.kind {
            WarningKind::DuplicateCollapsed { held, kept, .. } => (held, kept),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(left, [(2, 1)]);
}

fn pint(i: i64) -> plist::Value {
    plist::Value::Integer(i.into())
}

/// Build a plist dictionary from key/value pairs.
fn pdict(pairs: Vec<(&str, plist::Value)>) -> plist::Value {
    let mut d = plist::Dictionary::new();
    for (k, v) in pairs {
        d.insert(k.to_string(), v);
    }
    plist::Value::Dictionary(d)
}

/// A date `nanos` past `secs` after the epoch.
fn instant(secs: u64, nanos: u32) -> plist::Value {
    plist::Value::Date(plist::Date::from(
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(secs, nanos),
    ))
}

/// An input as [`xml_pass_warnings`] reads it: the node the reconcile sees, the
/// input as read when normalization rewrote it, and what it rewrote.
type Read = (
    Node<PlistLeaf>,
    Option<Node<PlistLeaf>>,
    Vec<Normalized<PlistLeaf>>,
);

/// What an XML run over `target` and `desired` (and `base`, if any) prints on
/// stderr before it writes, run in process through the pass's own
/// [`reconcile_and_judge`]: each input read as a binary plist would be and floored
/// for XML. `flags` are `--merge-key` specs, each after its flag. A run that
/// floors nothing fails, since a test about what the floor costs would then pass
/// vacuously. The CLI cases in tests/plist.rs keep the whole run honest.
fn xml_pass_warnings(
    name: &str,
    target: plist::Value,
    desired: plist::Value,
    base: Option<plist::Value>,
    flags: &[&str],
) -> String {
    let session = Plist::session(b"bplist00", &PlistFormat::Xml);
    let read = |value: &plist::Value| -> Read {
        let mut binary = Vec::new();
        value.to_writer_binary(&mut binary).unwrap();
        let node = Plist::parse(&binary).unwrap();
        match Plist::normalize_for_run(&node, &session).unwrap() {
            Some(normalized) => (normalized.node, Some(node), normalized.rewritten),
            None => (node, None, Vec::new()),
        }
    };
    let (desired, desired_original, desired_rewritten) = read(&desired);
    let (target, target_original, target_rewritten) = read(&target);
    let base = base.map(|base| read(&base).0);
    let specs: Vec<String> = flags
        .chunks(2)
        .map(|pair| match pair {
            ["--merge-key", spec] => spec.to_string(),
            other => panic!("{name}: not a --merge-key spec: {other:?}"),
        })
        .collect();
    let opts = Options {
        merge_keys: MergeKeys::parse(&specs, Plist::KIND.path_sep()).unwrap(),
        ..Options::default()
    };
    let (_, warnings) = reconcile_and_judge(
        NormalizedInput {
            seen: &target,
            original: target_original.as_ref(),
            rewritten: &target_rewritten,
        },
        NormalizedInput {
            seen: &desired,
            original: desired_original.as_ref(),
            rewritten: &desired_rewritten,
        },
        base.as_ref(),
        &opts,
    );
    let err: String = warnings
        .iter()
        .map(|warning| {
            format!(
                "config-graft: warning: {}\n",
                warning.render(Plist::KIND.path_sep())
            )
        })
        .collect();
    assert!(
        err.contains("was read as"),
        "{name} floored nothing, so it tests nothing:\n{err}"
    );
    err
}

/// The collapse warnings in `stderr`.
fn collapses(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.contains("that normalizing made"))
        .collect()
}

/// The duplicate warnings in `stderr`.
fn repeats(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| line.contains("times; array membership"))
        .collect()
}

/// The tail every date-floor warning ends with.
const FLOOR: &str = "an XML plist carries dates at one-second resolution; pass \
                     --plist-format binary to keep the full value";

/// The instant every fractional date in these tests floors to, as `--diff` and the
/// warnings render it.
const FLOORED: &str = "<date 1970-01-12T13:46:40Z>";

#[test]
fn a_collapse_across_target_and_desired_warns() {
    // Neither array repeats a value on its own, so the loss only appears once
    // membership unions them: TARGET's whole second and DESIRED's fractional one
    // floor together and the merge keeps a single element.
    let err = xml_pass_warnings(
        "across",
        pdict(vec![(
            "checks",
            plist::Value::Array(vec![instant(1_000_000, 0)]),
        )]),
        pdict(vec![(
            "checks",
            plist::Value::Array(vec![instant(1_000_000, 500_000_000)]),
        )]),
        None,
        &[],
    );
    assert!(
        err.contains("array `checks` held 2 values that normalizing made identical"),
        "stderr was: {err}"
    );
}

#[test]
fn normalization_does_not_warn_where_nothing_is_dropped() {
    // Four shapes where the floor conflates values and nothing is lost by it: a
    // scalar date on both sides, where DESIRED simply wins; an array of dicts and
    // an array of arrays, both unmanaged and so copied through with every element;
    // and a managed array the user removed from DESIRED, which is pruned.
    let quiet = |name: &str,
                 target_value: plist::Value,
                 desired: plist::Value,
                 base: Option<plist::Value>| {
        let target = pdict(vec![(name, target_value), ("a", pint(1))]);
        let err = xml_pass_warnings(name, target, desired, base, &[]);
        assert!(
            !err.contains("normalizing made identical"),
            "{name} warned about a collapse that did not happen:\n{err}"
        );
    };

    // A scalar key both sides floor to the same instant: DESIRED simply wins.
    quiet(
        "d",
        instant(1_000_000, 300_000_000),
        pdict(vec![("d", instant(1_000_000, 700_000_000))]),
        None,
    );
    // Dates inside an array of dicts, with the array unmanaged.
    quiet(
        "k",
        plist::Value::Array(vec![
            pdict(vec![("d", instant(1_000_000, 300_000_000))]),
            pdict(vec![("d", instant(1_000_000, 700_000_000))]),
        ]),
        pdict(vec![("a", pint(2))]),
        None,
    );
    // Dates inside an array of arrays, with the array unmanaged.
    quiet(
        "n",
        plist::Value::Array(vec![
            plist::Value::Array(vec![instant(1_000_000, 300_000_000)]),
            plist::Value::Array(vec![instant(1_000_000, 700_000_000)]),
        ]),
        pdict(vec![("a", pint(2))]),
        None,
    );
    // A managed array DESIRED dropped: pruned, not collapsed.
    let pruned = plist::Value::Array(vec![
        instant(1_000_000, 300_000_000),
        instant(1_000_000, 700_000_000),
    ]);
    quiet(
        "l",
        pruned.clone(),
        pdict(vec![("a", pint(2))]),
        Some(pdict(vec![("l", pruned), ("a", pint(1))])),
    );
}

/// What an XML run where TARGET's `key` holds two dates within one second prints:
/// flooring collapses them, so it warns of a collapse at `key`.
fn collapse_stderr(key: &str) -> Vec<u8> {
    xml_pass_warnings(
        "collapse",
        pdict(vec![(
            key,
            plist::Value::Array(vec![
                instant(1_000_000, 200_000_000),
                instant(1_000_000, 700_000_000),
            ]),
        )]),
        pdict(vec![(
            key,
            plist::Value::Array(vec![instant(1_000_000, 0)]),
        )]),
        None,
        &[],
    )
    .into_bytes()
}

#[test]
fn a_control_bearing_key_is_escaped_in_its_collapse_diagnostic() {
    // The reported path escapes at render time only: the path is built from the
    // real key, which is what the collapse check walks the inputs by.
    let stderr = collapse_stderr(&format!("a{}b", char::from(127u8)));
    let err = String::from_utf8_lossy(&stderr);
    assert!(
        err.contains("that normalizing made identical"),
        "the collapse diagnostic was lost: {err}"
    );
    assert!(
        err.contains(&format!(r#""a{}u007fb""#, '\\')),
        "path not escaped: {err}"
    );
    assert!(!stderr.contains(&127u8), "raw byte reached stderr");
}

#[test]
fn a_quoted_key_still_escapes_a_delete_byte() {
    let stderr = collapse_stderr(&format!("[a{}b", char::from(127u8)));
    let err = String::from_utf8_lossy(&stderr);
    assert!(err.contains(r#""[a\u007fb""#), "path not escaped: {err}");
    assert!(!stderr.contains(&127u8), "raw byte reached stderr");
}

#[test]
fn a_key_collision_made_by_the_floor_is_reported_as_a_collapse() {
    // Under `--merge-key`, records whose key dates differ only below a second share
    // one floored key: the file never held that key twice, but the merge still
    // keeps at most one of the records.
    let record = |(secs, nanos), v| pdict(vec![("id", instant(secs, nanos)), ("v", pint(v))]);
    let records = |ids: &[(u64, u32)], first: i64| {
        let records = (first..).zip(ids).map(|(v, id)| record(*id, v)).collect();
        pdict(vec![("l", plist::Value::Array(records))])
    };
    let other = (1_000_005, 0);
    // The stderr of a run, and its (repeats, collapses) report counts.
    let run_case = |name: &str,
                    target_ids: &[(u64, u32)],
                    desired_ids: &[(u64, u32)],
                    base_ids: Option<&[(u64, u32)]>| {
        let err = xml_pass_warnings(
            name,
            records(target_ids, 1),
            records(desired_ids, 100),
            base_ids.map(|base_ids| records(base_ids, 1)),
            &["--merge-key", "id"],
        );
        let count = |needle: &str| err.lines().filter(|l| l.contains(needle)).count();
        let counts = (
            count("times; array membership"),
            count("keys that normalizing made"),
        );
        (err, counts)
    };
    // DESIRED's record is keyed on another second, so it matches none of TARGET's.
    let reports =
        |name: &str, target_ids: &[(u64, u32)]| run_case(name, target_ids, &[other], None).1;

    let at = |nanos| (1_000_000, nanos);
    assert_eq!(
        reports("distinct", &[at(200_000_000), at(700_000_000)]),
        (0, 1)
    );
    assert_eq!(
        reports("repeated", &[at(700_000_000), at(700_000_000)]),
        (1, 0)
    );
    assert_eq!(reports("untouched", &[at(0), at(700_000_000)]), (0, 1));
    // Another record's key is a different identity, not a distinct original.
    assert_eq!(
        reports(
            "beside-another",
            &[at(700_000_000), at(700_000_000), (1_000_002, 300_000_000)]
        ),
        (1, 0)
    );
    // The floor folds an unmanaged record under a managed key that BASE then
    // prunes: nothing of either survives, and that is still a loss.
    let (_, counts) = run_case(
        "pruned",
        &[at(200_000_000), at(700_000_000)],
        &[other],
        Some(&[at(200_000_000)]),
    );
    assert_eq!(counts, (0, 1));
    // Both inputs collapsing onto one key are one collapse, of all four values.
    let (err, counts) = run_case(
        "both-sides",
        &[at(200_000_000), at(700_000_000)],
        &[at(300_000_000), at(800_000_000)],
        None,
    );
    assert_eq!(counts, (0, 1));
    assert!(err.contains("held 4 keys"), "{err}");
    // An input's genuine repeat still counts toward the other input's collapse.
    let (err, counts) = run_case(
        "genuine-and-floored",
        &[at(200_000_000), at(200_000_000)],
        &[at(300_000_000), at(700_000_000)],
        None,
    );
    assert_eq!(counts, (1, 1));
    assert!(err.contains("held 3 keys"), "{err}");
    // A key from each input that only the floor made equal: the merge matches the
    // two records and folds them into one, which is a collapse too.
    let (err, counts) = run_case("matched-across", &[at(700_000_000)], &[at(0)], None);
    assert_eq!(counts, (0, 1));
    assert!(err.contains("held 2 keys"), "{err}");
}

#[test]
fn an_array_inside_an_element_is_not_judged_as_one_the_reconcile_combined() {
    // The engine takes an element whole, so an array inside one is never combined
    // with anything and cannot lose a value to a collapse. Judging it anyway, by
    // its position, compares it with whatever the result happens to hold there.
    let array = plist::Value::Array;
    let fraction = |nanos| instant(1_000_000, nanos);

    // An element BASE says DESIRED dropped is pruned, so every later element moves
    // up one place: the result's `arr[1]` is TARGET's `arr[2]`, which holds one
    // copy of the instant TARGET's `arr[1]` holds two of. DESIRED is as long as
    // TARGET, so each of TARGET's positions has a DESIRED element to pair with.
    let shifted = array(vec![
        array(vec![pint(1)]),
        array(vec![fraction(200_000_000), fraction(700_000_000)]),
        array(vec![fraction(0)]),
    ]);
    let unrelated = array(vec![
        array(vec![pint(9)]),
        array(vec![pint(8)]),
        array(vec![pint(7)]),
    ]);
    let err = xml_pass_warnings(
        "shifted",
        pdict(vec![("arr", shifted)]),
        pdict(vec![("arr", unrelated)]),
        Some(pdict(vec![("arr", array(vec![array(vec![pint(1)])]))])),
        &[],
    );
    assert_eq!(collapses(&err), Vec::<&str>::new(), "stderr was: {err}");

    // TARGET's and DESIRED's first elements are unrelated, so the one collapse is
    // the outer array's: the two elements became one.
    let err = xml_pass_warnings(
        "paired",
        pdict(vec![(
            "arr",
            array(vec![array(vec![fraction(200_000_000)])]),
        )]),
        pdict(vec![(
            "arr",
            array(vec![array(vec![fraction(700_000_000)])]),
        )]),
        None,
        &[],
    );
    assert_eq!(
        collapses(&err),
        [format!(
            "config-graft: warning: array `arr` held 2 values that normalizing made \
             identical, and membership is a set, so only 1 survived; {FLOOR}"
        )],
        "stderr was: {err}"
    );

    // A date in a nested array floors onto the same instant as a date that is an
    // element, but `[x]` and `x` are different elements, so nothing collapsed.
    let err = xml_pass_warnings(
        "nested",
        pdict(vec![(
            "arr",
            array(vec![
                array(vec![fraction(200_000_000)]),
                fraction(700_000_000),
            ]),
        )]),
        pdict(vec![("arr", array(vec![instant(0, 0)]))]),
        None,
        &[],
    );
    assert_eq!(collapses(&err), Vec::<&str>::new(), "stderr was: {err}");
}

#[test]
fn a_repeat_is_counted_by_the_original_that_repeats() {
    // The file holds two instants twice each, which floor to one value held four
    // times. It genuinely held a repeat of two, not of three: the other pair is a
    // collapse, and is reported as one.
    let fraction = |nanos| instant(1_000_000, nanos);
    let err = xml_pass_warnings(
        "repeats",
        pdict(vec![(
            "l",
            plist::Value::Array(vec![
                fraction(200_000_000),
                fraction(200_000_000),
                fraction(700_000_000),
                fraction(700_000_000),
            ]),
        )]),
        pdict(vec![("l", plist::Value::Array(vec![instant(0, 0)]))]),
        None,
        &[],
    );
    assert_eq!(
        repeats(&err),
        [format!(
            "config-graft: warning: array `l` in TARGET holds {FLOORED} 2 times; array \
             membership is a set, so one is in the result"
        )],
        "stderr was: {err}"
    );
    assert_eq!(collapses(&err).len(), 1, "stderr was: {err}");
}

#[test]
fn a_collapse_inside_a_keyed_record_is_reported_at_the_record() {
    // The merge matches the `web` record on both sides and merges its fields, so
    // its `tags` arrays are combined like any other -- and named through the
    // record, which is how the merge found it.
    let fraction = |nanos| instant(1_000_000, nanos);
    let servers = |tags| {
        pdict(vec![(
            "servers",
            plist::Value::Array(vec![pdict(vec![
                ("name", plist::Value::String("web".into())),
                ("tags", plist::Value::Array(tags)),
            ])]),
        )])
    };
    let at_tags = format!(
        "config-graft: warning: array `servers[name=\"web\"]:tags` held 2 values that \
         normalizing made identical, and membership is a set, so only 1 survived; {FLOOR}"
    );
    let merge_key = ["--merge-key", "name"];

    // One instant from each side, floored together.
    let err = xml_pass_warnings(
        "across",
        servers(vec![fraction(200_000_000)]),
        servers(vec![fraction(700_000_000)]),
        None,
        &merge_key,
    );
    assert_eq!(collapses(&err), [at_tags.as_str()], "stderr was: {err}");

    // Two instants on one side: a collapse, not a repeat the file held.
    let err = xml_pass_warnings(
        "within",
        servers(vec![fraction(200_000_000), fraction(700_000_000)]),
        servers(vec![instant(5, 0)]),
        None,
        &merge_key,
    );
    assert_eq!(collapses(&err), [at_tags.as_str()], "stderr was: {err}");
    assert_eq!(repeats(&err), Vec::<&str>::new(), "stderr was: {err}");

    // The record sits at a different position in each input, and only DESIRED's
    // array holds anything floored: what normalization rewrote is found where each
    // input holds the record, not at one shared position.
    let name = |name: &str| pdict(vec![("name", plist::Value::String(name.into()))]);
    let web = |tags| {
        pdict(vec![
            ("name", plist::Value::String("web".into())),
            ("tags", plist::Value::Array(tags)),
        ])
    };
    let err = xml_pass_warnings(
        "moved",
        pdict(vec![(
            "servers",
            plist::Value::Array(vec![name("a"), name("b"), web(vec![fraction(0)])]),
        )]),
        pdict(vec![(
            "servers",
            plist::Value::Array(vec![web(vec![fraction(700_000_000)])]),
        )]),
        None,
        &merge_key,
    );
    assert_eq!(collapses(&err), [at_tags.as_str()], "stderr was: {err}");

    // Inside a record, merge-key scopes start again from the record, as the merge
    // does: `tags=id` keys the record's own `tags`, so two tags whose ids floor
    // together are one key, not a repeat the file held.
    let tag = |id, value| pdict(vec![("id", id), ("v", pint(value))]);
    let err = xml_pass_warnings(
        "scoped",
        servers(vec![
            tag(fraction(100_000_000), 1),
            tag(fraction(700_000_000), 2),
        ]),
        servers(vec![tag(instant(5, 0), 3)]),
        None,
        &["--merge-key", "servers=name", "--merge-key", "tags=id"],
    );
    assert_eq!(
        collapses(&err),
        [format!(
            "config-graft: warning: array `servers[name=\"web\"]:tags` held 2 keys that \
             normalizing made [id={FLOORED}], and records sharing a key are merged, so \
             only 1 survived; {FLOOR}"
        )],
        "stderr was: {err}"
    );
    assert_eq!(repeats(&err), Vec::<&str>::new(), "stderr was: {err}");
}

#[test]
fn a_collapse_under_a_nested_merge_key_is_judged_by_the_key() {
    let fraction = |nanos| instant(1_000_000, nanos);
    let record = |id, tags| {
        pdict(vec![
            ("m", pdict(vec![("id", id)])),
            ("tags", plist::Value::Array(tags)),
        ])
    };
    let records = |records| pdict(vec![("l", plist::Value::Array(records))]);
    let tag = |id, v| pdict(vec![("k", pdict(vec![("id", id)])), ("v", pint(v))]);
    let keyed_collapse = |array: &str, key: &str| {
        format!(
            "config-graft: warning: array `{array}` held 2 keys that normalizing made \
             [{key}={FLOORED}], and records sharing a key are merged, so only 1 survived; \
             {FLOOR}"
        )
    };

    // Two nested keys floored to one, and the same key held twice, which is a
    // repeat rather than a collapse.
    let two = |first, second| {
        xml_pass_warnings(
            "nested-key",
            records(vec![
                record(fraction(first), vec![]),
                record(fraction(second), vec![pint(1)]),
            ]),
            records(vec![record(instant(5, 0), vec![])]),
            None,
            &["--merge-key", "l=m:id"],
        )
    };
    let err = two(300_000_000, 700_000_000);
    assert_eq!(collapses(&err), [keyed_collapse("l", "m:id")], "{err}");
    assert_eq!(repeats(&err), Vec::<&str>::new(), "{err}");
    let err = two(300_000_000, 300_000_000);
    assert_eq!(collapses(&err), Vec::<&str>::new(), "{err}");
    assert_eq!(repeats(&err).len(), 1, "{err}");

    // A nested scoped key inside a record matched by a nested one.
    let web = || plist::Value::String("web".into());
    let err = xml_pass_warnings(
        "nested-scope",
        records(vec![record(
            web(),
            vec![tag(fraction(100_000_000), 1), tag(fraction(700_000_000), 2)],
        )]),
        records(vec![record(web(), vec![tag(instant(5, 0), 3)])]),
        None,
        &["--merge-key", "l=m:id", "--merge-key", "tags=k:id"],
    );
    assert_eq!(
        collapses(&err),
        [keyed_collapse(r#"l[m:id="web"]:tags"#, "k:id")],
        "{err}"
    );
    assert_eq!(repeats(&err), Vec::<&str>::new(), "{err}");
}

#[test]
fn a_keyed_collapse_escapes_what_a_terminal_would_act_on() {
    // The collapse names the key the records now share as a selector, so a bidi
    // override in the merge-key field is escaped there as it is in a path.
    let override_ = char::from_u32(0x202e).unwrap();
    let field = format!("i{override_}d");
    let record = |nanos, other: &str| {
        pdict(vec![
            (field.as_str(), instant(1_000_000, nanos)),
            (other, pint(1)),
        ])
    };
    let err = xml_pass_warnings(
        "escaped-field",
        pdict(vec![(
            "l",
            plist::Value::Array(vec![record(300_000_000, "a"), record(700_000_000, "b")]),
        )]),
        pdict(vec![(
            "l",
            plist::Value::Array(vec![pdict(vec![(field.as_str(), instant(5, 0))])]),
        )]),
        None,
        &["--merge-key", &field],
    );
    assert_eq!(
        collapses(&err),
        [format!(
            "config-graft: warning: array `l` held 2 keys that normalizing made \
             [i\\u{{202e}}d={FLOORED}], and records sharing a key are merged, so only 1 \
             survived; {FLOOR}"
        )],
        "stderr was: {err}"
    );
    assert!(
        !err.contains(override_),
        "a raw override reached the terminal: {err:?}"
    );
}
