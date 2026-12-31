//! YAML CLI integration tests.

use std::fs;

mod common;
use common::{applies_then_settles, run, stderr_of, Fixture};

fn assert_yaml_eq(actual: &str, expected: &str) {
    use saphyr::LoadableYamlNode;
    let a = saphyr::Yaml::load_from_str(actual).expect("parse actual YAML");
    let e = saphyr::Yaml::load_from_str(expected).expect("parse expected YAML");
    assert_eq!(
        a, e,
        "\n--- actual ---\n{actual}\n--- expected ---\n{expected}"
    );
}

#[test]
fn yaml_null_is_a_value_not_a_delete() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "a: 1\n").unwrap();
    fs::write(&desired, "a: null\n").unwrap();

    let out = run(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert_yaml_eq(&fs::read_to_string(&target).unwrap(), "a: null\n");
}

#[test]
fn keeps_target_key_order_and_appends_new_keys() {
    yaml_golden(
        "c: 1\nb:\n  z: 1\n  y: 2\n",
        "b:\n  x: 3\n  w: 4\nq: 5\na: 2\n",
        None,
        "c: 1\nb:\n  z: 1\n  y: 2\n  x: 3\n  w: 4\nq: 5\na: 2\n",
    );
}

// ----- YAML comment-preservation goldens (byte-exact) -----

/// Apply `desired` onto `target` (optional `base`) and assert the exact output
/// bytes.
fn yaml_golden(target_text: &str, desired_text: &str, base_text: Option<&str>, expected: &str) {
    yaml_golden_run(target_text, desired_text, base_text, expected);
}

/// [`yaml_golden`], then a second run with the same inputs, which must leave
/// the file as the first wrote it, and a `--check` that finds nothing pending.
fn yaml_golden_settles(
    target_text: &str,
    desired_text: &str,
    base_text: Option<&str>,
    expected: &str,
) {
    let (fx, args) = yaml_golden_run(target_text, desired_text, base_text, expected);
    let mut argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let again = run(&argv);
    assert!(again.status.success(), "{again:?}");
    assert_eq!(
        fs::read_to_string(fx.target()).unwrap(),
        expected,
        "a second run rewrote the file"
    );
    argv.push("--check");
    let settled = run(&argv);
    assert_eq!(settled.status.code(), Some(0), "{settled:?}");
}

/// The run behind [`yaml_golden`], returning its fixture and arguments.
fn yaml_golden_run(
    target_text: &str,
    desired_text: &str,
    base_text: Option<&str>,
    expected: &str,
) -> (Fixture, Vec<String>) {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, target_text).unwrap();
    fs::write(&desired, desired_text).unwrap();
    let mut args = vec![
        "yaml".to_string(),
        target.to_str().unwrap().to_string(),
        desired.to_str().unwrap().to_string(),
    ];
    if let Some(b) = base_text {
        let base = fx.base();
        fs::write(&base, b).unwrap();
        args.push(base.to_str().unwrap().to_string());
    }
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run(&argv);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), expected);
    (fx, args)
}

#[test]
fn value_change_preserves_comments_and_blanks() {
    yaml_golden(
        "# top\na: 1  # inline\nb: 2\n\n# section\nc: 3\n",
        "a: 9\n",
        None,
        "# top\na: 9  # inline\nb: 2\n\n# section\nc: 3\n",
    );
}

#[test]
fn value_change_longer_then_shorter() {
    yaml_golden("a: 1\n", "a: 1000000\n", None, "a: 1000000\n");
    yaml_golden("a: 12345\n", "a: 1\n", None, "a: 1\n");
}

#[test]
fn removal_keeps_standalone_comment_above_survivor() {
    // b is in BASE and dropped from DESIRED; its line goes, the comment stays.
    yaml_golden(
        "a: 1\n# keep\nb: 2\nc: 3\n",
        "a: 1\nc: 3\n",
        Some("a: 1\nb: 2\nc: 3\n"),
        "a: 1\n# keep\nc: 3\n",
    );
}

#[test]
fn removal_collapses_empty_parent() {
    yaml_golden(
        "a: 1\nsec:\n  only: 5\n",
        "a: 1\n",
        Some("a: 1\nsec:\n  only: 5\n"),
        "a: 1\n",
    );
}

#[test]
fn removal_keeps_a_mapping_the_app_already_emptied() {
    let target = "a: 1\nsec: {}  # app cleared\nother:\n  gone: 5\n  kept: {}\n";
    yaml_golden(
        target,
        "a: 1\n",
        Some("a: 1\nsec:\n  only: 5\nother:\n  gone: 5\n  kept:\n    x: 1\n"),
        "a: 1\nsec: {}  # app cleared\nother:\n  kept: {}\n",
    );
}

#[test]
fn removal_keeps_a_parent_desired_declares_empty_and_reruns_clean() {
    let fx = Fixture::new("yaml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target, "a: 1  # keep\nsec:\n  only: 5\n").unwrap();
    fs::write(&desired, "sec: {}\n").unwrap();
    fs::write(&base, "sec:\n  only: 5\n").unwrap();
    let paths = [
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];

    let out = run(&[&["yaml"], &paths[..]].concat());
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let first = fs::read_to_string(&target).unwrap();
    assert_eq!(first, "a: 1  # keep\nsec: {}\n");

    fs::copy(&desired, &base).unwrap();
    let out = run(&[&["yaml", "--check"], &paths[..]].concat());
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), first);
}

#[test]
fn filling_an_empty_flow_mapping_rewrites_it_as_a_block() {
    yaml_golden(
        "sec: {}\nz: 1  # keep\n",
        "sec:\n  x: 1\n",
        None,
        "sec:\n  x: 1\nz: 1  # keep\n",
    );
}

#[test]
fn filling_an_empty_flow_mapping_keeps_its_comments() {
    for (target, expected) in [
        ("sec: {}  # note\n", "sec:  # note\n  x: 1\n"),
        (
            "sec: { # in\n  # own\n  } # end\n",
            "sec: # in # end\n  # own\n  x: 1\n",
        ),
    ] {
        yaml_golden_settles(target, "sec:\n  x: 1\n", None, expected);
    }
    for (target, expected) in [
        ("{} # note\n", "# note\nx: 1\n"),
        ("--- {} # note\n", "--- # note\nx: 1\n"),
        (
            "{}\n\n  # under\n    # it\n# after\n",
            "  # under\n    # it\nx: 1\n# after\n",
        ),
        (
            "# a\n{ # in\n  # own\n} # end\n# b\n",
            "# a\n# in # end\n  # own\nx: 1\n# b\n",
        ),
    ] {
        yaml_golden_settles(target, "x: 1\n", None, expected);
    }
}

#[test]
fn a_value_that_changes_kind_keeps_the_comments_on_its_entrys_lines() {
    for (target, desired, expected) in [
        (
            "k:  # key\n  # in\n  - a  # a\n  # mid\n  - b\n  # after\nz: 1\n",
            "k: 1\n",
            "k: 1  # key\n  # in\n  # mid\n  # after\nz: 1\n",
        ),
        (
            "k:  # key\n  # in\n  - a  # a\n      # a\n  # after\n",
            "k: {x: 1}\n",
            "k:  # key\n  # in\n  # after\n  x: 1\n",
        ),
        (
            "k:  # key\n  # own\n  a  # a\n",
            "k: [1]\n",
            "k:  # key  # a\n  # own\n  - 1\n",
        ),
        ("k: |  # key\n  # text\n", "k: [1]\n", "k:  # key\n  - 1\n"),
        (
            "k: a\n\n    # own\nz: 1\n",
            "k: [1]\n",
            "k:\n    # own\n  - 1\nz: 1\n",
        ),
        (
            "k: [ # in\n  a, # a\n  ] # key\n",
            "k: {}\n",
            "k: {} # key\n",
        ),
        ("k: a#b\n", "k: [1]\n", "k:\n  - 1\n"),
    ] {
        yaml_golden_settles(target, desired, None, expected);
    }
    yaml_keyed_golden(
        "d: &d {x: 1}\nl:\n  - name: a\n    env: # key\n      *d\n",
        "l: [{name: a, env: {x: 2}}]\n",
        None,
        "d: &d {x: 1}\nl:\n  - name: a\n    env: # key\n      x: 2\n",
    );
    yaml_golden_settles(
        "b: &b {x: 1}\nl:\n  - *b # c\n  - z\n",
        "b: {x: 2}\nl: [w]\n",
        None,
        "b: &b {x: 2}\nl:\n  - # c\n    x: 1\n  - z\n  - w\n",
    );
}

#[test]
fn emptying_a_collection_keeps_the_comments_that_are_not_an_entrys() {
    yaml_golden(
        "# above\nsec:  # key\n  x: 1\n  # mid\n  y: 2  # last\n  # after\napp: true\n",
        "sec: {}\n",
        Some("sec:\n  x: 1\n  y: 2\n"),
        "# above\nsec: {}  # key\n  # mid\n  # after\napp: true\n",
    );
    for (target, expected) in [
        (
            "l:  # key\n  # above\n  - 1  # one\n      # under\n  # mid\n  - 2\nz: 1\n",
            "l: []  # key\n  # above\n  # mid\nz: 1\n",
        ),
        (
            "l:\n    - 1\n    # mid\n    - 2\n\n      # under\n    # after\n",
            "l: []\n    # mid\n    # after\n",
        ),
        (
            "? l # key\n: # colon\n  - 1\n  - 2\n",
            "l: [] # key # colon\n",
        ),
        ("l: [1, 2]  # end\n", "l: []  # end\n"),
        ("l: [ # open\n  1, 2]\n", "l: [ # open\n  ]\n"),
        ("l: [1, # one\n  2]\n", "l: []\n"),
        (
            "l: &a#b  # key\n# left\n  - 1\n  - 2\n",
            "l: []  # key\n# left\n",
        ),
        (
            "l: [ # open\n  # above\n  1, # one\n  # mid\n  2\n] # end\n",
            "l: [ # open\n  # above\n  # mid\n  ] # end\n",
        ),
    ] {
        yaml_golden_settles(target, "l: []\n", Some("l: [1, 2]\n"), expected);
    }
}

#[test]
fn a_declared_empty_flow_mapping_is_kept() {
    yaml_golden_settles(
        "sec: {only: 5}  # c\napp: true\n",
        "sec: {}\n",
        Some("sec:\n  only: 5\n"),
        "sec: {}  # c\napp: true\n",
    );
}

#[test]
fn a_flow_sequence_changed_in_a_block_mapping_keeps_its_anchor_and_comment() {
    yaml_golden_settles(
        "a: &x [1, 2]  # keep\nb: 1\n",
        "a: [1, 2, 3]\n",
        None,
        "a: &x [1, 2, 3]  # keep\nb: 1\n",
    );
    yaml_golden_settles(
        "m:\n  a: &x [1, 2]  # keep\n  b: 1\n",
        "m:\n  a: [1, 2, \"x,y\"]\n",
        None,
        "m:\n  a: &x [1, 2, \"x,y\"]  # keep\n  b: 1\n",
    );
    yaml_golden_settles(
        "a: &x [1, 2]  # keep\nb: 1\n",
        "a: 5\n",
        None,
        "a: &x 5  # keep\nb: 1\n",
    );
    yaml_golden_settles(
        "a: !!seq [1]  # keep\nb: 1\n",
        "a:\n  k: [1]\n",
        None,
        "a: {k: [1]}  # keep\nb: 1\n",
    );
}

#[test]
fn an_element_dropped_from_a_multi_line_flow_sequence_leaves_the_rest() {
    yaml_golden_settles(
        "a: &x\n  [1,\n   2]  # keep\nb: 1\n",
        "a: [1]\n",
        Some("a: [1, 2]\n"),
        "a: &x\n  [1]  # keep\nb: 1\n",
    );
    yaml_golden_settles(
        "a: [\n  1,  # one\n  2,\n]  # keep\nb: 1\n",
        "a: [1]\n",
        Some("a: [1, 2]\n"),
        "a: [\n  1,  # one\n]  # keep\nb: 1\n",
    );
}

#[test]
fn a_flow_value_changed_in_a_block_mapping_follows_its_own_style() {
    yaml_golden_settles(
        "a: [x]\n\"b\": 1\n",
        "a: [null, \"s\", {k: null}]\n",
        None,
        "a: [x, ~, s, {k: ~}]\n\"b\": 1\n",
    );
    yaml_golden_settles(
        "a: [\"x\",\"y\"]\nb:   1\n",
        "a: [x, y, null]\n",
        None,
        "a: [\"x\",\"y\",null]\nb:   1\n",
    );
    yaml_golden_settles(
        "a: {\"p\":1}\nb:   1\n",
        "a: {p: [1, null]}\n",
        None,
        "a: {\"p\":[1,null]}\nb:   1\n",
    );
    yaml_golden_settles(
        "a: {\"p\":1}\nb:   1\n",
        "a: [x, null]\n",
        None,
        "a: [\"x\",null]\nb:   1\n",
    );
    yaml_golden_settles(
        "a: [p,\n    q]  # keep\n",
        "a: [p, q, r]\n",
        None,
        "a: [p,\n    q, r]  # keep\n",
    );
    yaml_golden_settles(
        "a: [{\"p\":1}]\n",
        "a: [{p: x, q: [y]}]\n",
        None,
        "a: [{\"p\":1},{\"p\":\"x\",\"q\":[\"y\"]}]\n",
    );
}

#[test]
fn a_tag_on_the_line_before_a_changed_flow_value_goes_with_it() {
    yaml_golden_settles(
        "a: !!seq\n  [1]  # keep\nb: 1\n",
        "a: {}\n",
        Some("a: [1]\n"),
        "a: {}  # keep\nb: 1\n",
    );
    yaml_golden_settles(
        "a: &x !!seq\n  [1]\nb: 1\n",
        "a: 5\n",
        None,
        "a: &x 5\nb: 1\n",
    );
    yaml_golden_settles(
        "x: {a: !!seq\n  [1], b: 1}\n",
        "x: {a: {}, b: 1}\n",
        Some("x: {a: [1], b: 1}\n"),
        "x: {a: {}, b: 1}\n",
    );
}

#[test]
fn a_key_word_starting_with_an_exclamation_mark_is_not_a_tag() {
    yaml_golden_settles(
        "x !y: [1]  # c\nb: 1\n",
        "x !y: [1, 2]\n",
        None,
        "x !y: [1, 2]  # c\nb: 1\n",
    );
    yaml_golden_settles(
        "m: {x !y: [1], b: 1}\n",
        "m: {x !y: [1, 2], b: 1}\n",
        None,
        "m: {x !y: [1, 2], b: 1}\n",
    );
}

#[test]
fn a_tag_before_a_changed_flow_value_on_its_own_line_goes_with_it() {
    yaml_golden_settles(
        "a:\n  &x !!seq [1]  # keep\nb: 1\n",
        "a: {k: 1}\n",
        None,
        "a:\n  &x {k: 1}  # keep\nb: 1\n",
    );
    yaml_golden_settles("a:\n  !!seq [1]\nb: 1\n", "a: 5\n", None, "a:\n  5\nb: 1\n");
    yaml_golden_settles(
        "x: {a:\n  !!seq [1], b: 1}\n",
        "x: {a: {k: 1}, b: 1}\n",
        None,
        "x: {a:\n  {k: 1}, b: 1}\n",
    );
}

#[test]
fn an_empty_flow_value_turned_scalar_keeps_its_anchor_and_comment() {
    yaml_golden_settles(
        "a: &x {}  # keep\nb: 1\n",
        "a: 5\n",
        None,
        "a: &x 5  # keep\nb: 1\n",
    );
    yaml_golden_settles(
        "a: &x []  # keep\nb: 1\n",
        "a: null\n",
        None,
        "a: &x ~  # keep\nb: 1\n",
    );
}

#[test]
fn an_empty_flow_sequence_that_gains_entries_is_rewritten_as_a_block() {
    yaml_golden_settles(
        "a: []  # c\nb: 1\n",
        "a: [1]\n",
        None,
        "a:  # c\n  - 1\nb: 1\n",
    );
}

#[test]
fn a_flow_mapping_emptied_in_a_block_mapping_keeps_its_anchor_and_comment() {
    yaml_golden_settles(
        "a: &x {p: 1}  # keep\nb: 1\n",
        "a: {}\n",
        Some("a: {p: 1}\n"),
        "a: &x {}  # keep\nb: 1\n",
    );
}

#[test]
fn a_structural_change_under_an_explicit_key_is_written_at_the_line_indent() {
    yaml_golden(
        "? a\n: 5\nz: 1\n",
        "a:\n  b: 1\n",
        None,
        "a:\n  b: 1\nz: 1\n",
    );
    yaml_golden("? a\n: 5\n", "a:\n  b: 1\n", None, "a:\n  b: 1\n");
}

#[test]
fn a_structural_change_under_an_anchored_key_is_written_at_the_line_indent() {
    yaml_golden("&k a:\n  b: 1\nz: 1\n", "a: 5\n", None, "a: 5\nz: 1\n");
}

#[test]
fn a_structural_change_under_a_tagged_key_is_written_at_the_line_indent() {
    yaml_golden("!!str a:\n  b: 1\nz: 1\n", "a: 5\n", None, "a: 5\nz: 1\n");
}

#[test]
fn a_value_replaced_on_a_tab_indented_flow_line_keeps_the_tab() {
    yaml_golden(
        "x: {\n  \ta: 1,\n  \tb: {c: 1}\n}\n",
        "x:\n  b: 5\n",
        None,
        "x: {\n  \ta: 1,\n  \tb: 5\n}\n",
    );
}

#[test]
fn a_tab_before_a_re_rendered_block_entry_is_not_counted_as_indent() {
    yaml_golden(
        "x:\n  \tb: 1\n",
        "x: {b: [1, 2]}\n",
        None,
        "x:\n  b:\n    - 1\n    - 2\n",
    );
}

#[test]
fn keys_added_to_minified_json_go_inside_its_flow_mappings() {
    yaml_golden(
        "{\"m0\":{\"a\":1},\"m1\":{\"a\":1}}  # keep\n",
        "m0:\n  b: 2\nm1:\n  b: [x, {c: null}]\n",
        None,
        "{\"m0\":{\"a\":1,\"b\":2},\"m1\":{\"a\":1,\"b\":[\"x\",{\"c\":null}]}}  # keep\n",
    );
}

#[test]
fn a_key_added_to_a_flow_value_goes_inside_it() {
    yaml_golden(
        "# top\nx: {a: 1, }  # keep\ny: 2\n",
        "x:\n  b: two words\n",
        None,
        "# top\nx: {a: 1, b: two words, }  # keep\ny: 2\n",
    );
}

#[test]
fn a_sequence_changed_in_a_flow_mapping_is_written_in_flow_form() {
    yaml_golden(
        "p: {a: [1]}  # keep\nz: 1\n",
        "p:\n  a: [1, 2]\n",
        None,
        "p: {a: [1, 2]}  # keep\nz: 1\n",
    );
    yaml_golden(
        "p: {a: [1]}\n",
        "p: {a: [1, 2], b: 3}\n",
        None,
        "p: {a: [1, 2], b: 3}\n",
    );
    yaml_golden(
        "{a: [1], b: 2}\n",
        "a: [1, 2]\n",
        None,
        "{a: [1, 2], b: 2}\n",
    );
    yaml_golden(
        "p: {a: {b: [1]}}\n",
        "p: {a: {b: [1, 2]}}\n",
        None,
        "p: {a: {b: [1, 2]}}\n",
    );
    yaml_golden(
        "p: {a: [{id: 1}]}\n",
        "p: {a: [{id: 1}, {id: 2, m: [x]}]}\n",
        None,
        "p: {a: [{id: 1}, {id: 2, m: [x]}]}\n",
    );
    yaml_golden(
        "{\"p\":{\"a\":[1],\"b\":2}}\n",
        "p: {a: [1, {c: s}]}\n",
        None,
        "{\"p\":{\"a\":[1,{\"c\":\"s\"}],\"b\":2}}\n",
    );
}

#[test]
fn a_sequence_in_a_flow_mapping_loses_and_gains_elements() {
    yaml_golden(
        "p: {a: [1, 2, 3], b: 2}\n",
        "p: {a: [1, 3]}\n",
        Some("p: {a: [1, 2, 3]}\n"),
        "p: {a: [1, 3], b: 2}\n",
    );
    yaml_golden(
        "p: {a: [1], b: 2}\n",
        "p: {a: []}\n",
        Some("p: {a: [1]}\n"),
        "p: {a: [], b: 2}\n",
    );
    yaml_golden(
        "p: {a: [], b: 2}\n",
        "p: {a: [1]}\n",
        None,
        "p: {a: [1], b: 2}\n",
    );
    yaml_golden(
        "p: {a: [ ], b: 2}\n",
        "p: {a: [1]}\n",
        None,
        "p: {a: [1], b: 2}\n",
    );
}

#[test]
fn a_sequence_in_a_flow_mapping_keeps_its_mappings_trailing_commas() {
    yaml_golden(
        "p: {a: [1, ], b: 2, }\n",
        "p: {a: [1, 2]}\n",
        None,
        "p: {a: [1, 2, ], b: 2, }\n",
    );
    yaml_golden(
        "p: {b: 2, a: [1 ,\t], }\n",
        "p: {a: [1, 2]}\n",
        None,
        "p: {b: 2, a: [1, 2 ,\t], }\n",
    );
}

#[test]
fn a_sequence_in_a_flow_mapping_quotes_strings_that_would_be_retyped() {
    yaml_golden(
        "p: {a: [x]}\n",
        "p: {a: [x, two words, 'yes', 'NO', '1:30', '0o17', 'a,b', '[q]', 'k: v', '#h', '']}\n",
        None,
        "p: {a: [x, two words, \"yes\", \"NO\", \"1:30\", \"0o17\", \"a,b\", \"[q]\", \"k: v\", \"#h\", \"\"]}\n",
    );
    yaml_golden(
        "{\"a\": [\"x\"]}\n",
        "a: [x, two words, 'yes', null]\n",
        None,
        "{\"a\": [\"x\", \"two words\", \"yes\", null]}\n",
    );
}

#[test]
fn a_value_in_a_flow_mapping_changes_type_in_flow_form() {
    yaml_golden(
        "p: {a: 1, b: 2}\n",
        "p: {a: [1]}\n",
        None,
        "p: {a: [1], b: 2}\n",
    );
    yaml_golden(
        "p: {a: [1], b: 2}\n",
        "p: {a: 1}\n",
        None,
        "p: {a: 1, b: 2}\n",
    );
    yaml_golden(
        "p: {a: 1, b: 2}\n",
        "p: {a: {x: 1}}\n",
        None,
        "p: {a: {x: 1}, b: 2}\n",
    );
    yaml_golden(
        "p: {a: {x: 1}, b: 2}\n",
        "p: {a: 5}\n",
        None,
        "p: {a: 5, b: 2}\n",
    );
    yaml_golden(
        "p: {a: {x: 1, }, b: 2}\n",
        "p: {a: [1]}\n",
        None,
        "p: {a: [1], b: 2}\n",
    );
    yaml_golden(
        "p: {a: {x: 1}, b: 2}\n",
        "p: {a: {}}\n",
        Some("p: {a: {x: 1}}\n"),
        "p: {a: {}, b: 2}\n",
    );
}

#[test]
fn a_flow_value_closed_on_a_later_line_is_replaced_through_its_bracket() {
    for (target, expected) in [
        ("p: {a: {x: 1,\n  }, b: 2}\n", "p: {a: [1], b: 2}\n"),
        ("p: {a: {x: 1\n  }, b: 2}\n", "p: {a: [1], b: 2}\n"),
        ("p: {a: {x: 1, # c\n  }, b: 2}\n", "p: {a: [1], b: 2}\n"),
        (
            "p: {a: [x\n  ], b: 2}\n",
            "p: {a: [x,\n        1\n  ], b: 2}\n",
        ),
    ] {
        yaml_golden(target, "p: {a: [1]}\n", None, expected);
    }
    yaml_golden(
        "{\n  \"a\": {\n    \"x\": 1,\n  },\n  \"b\": 2\n}\n",
        "a: {}\n",
        Some("a: {x: 1}\n"),
        "{\n  \"a\": {},\n  \"b\": 2\n}\n",
    );
}

#[test]
fn an_element_added_to_a_multi_line_flow_sequence_gets_a_line_of_its_own() {
    yaml_golden(
        "p: {\n  a: [\n    1, # one\n    2\n  ],\n  b: 2\n}\n",
        "p: {a: [1, 2, 3]}\n",
        None,
        "p: {\n  a: [\n    1, # one\n    2,\n    3\n  ],\n  b: 2\n}\n",
    );
    yaml_golden(
        "{\n  \"a\": [\n    1\n  ],\n  \"b\": 2\n}\n",
        "a: [1, 2]\n",
        None,
        "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": 2\n}\n",
    );
    yaml_golden(
        "p: {\r\n  a: [1],\r\n  b: 2\r\n}\r\n",
        "p: {a: [1, 2]}\n",
        None,
        "p: {\r\n  a: [1, 2],\r\n  b: 2\r\n}\r\n",
    );
}

#[test]
fn a_sequence_in_a_flow_mapping_keeps_its_anchor_and_tag() {
    yaml_golden(
        "p: {a: &x [1], b: 2}\n",
        "p: {a: [1, 2]}\n",
        None,
        "p: {a: &x [1, 2], b: 2}\n",
    );
    yaml_golden(
        "p: {a: !!seq [1], b: 2}\n",
        "p: {a: [1, 2]}\n",
        None,
        "p: {a: !!seq [1, 2], b: 2}\n",
    );
}

#[test]
fn an_alias_in_a_flow_mapping_is_replaced_by_the_changed_sequence() {
    yaml_golden(
        "x: &y [1]\np: {a: *y, b: 2}\n",
        "p: {a: [1, 2]}\n",
        None,
        "x: &y [1]\np: {a: [1, 2], b: 2}\n",
    );
    yaml_golden(
        "x: &e {}\np: {a: *e}\n",
        "p: {a: [1]}\n",
        None,
        "x: &e {}\np: {a: [1]}\n",
    );
}

#[test]
fn a_sequence_change_in_a_flow_mapping_that_an_alias_sees_is_refused() {
    let err = yaml_refuses("p: {a: &x [1], b: *x}\n", "p: {a: [1, 2]}\n");
    assert!(
        err.contains(" at `p.b`: the edited text does not read back as the result"),
        "{err}"
    );
    yaml_golden_settles(
        "p: {a: [&e 1], b: *e}\n",
        "p: {a: [1, 2]}\n",
        None,
        "p: {a: [&e 1, 2], b: *e}\n",
    );
}

#[test]
fn a_sequence_change_beside_a_prune_on_one_flow_line() {
    yaml_golden_settles(
        "p: {a: [1], b: 2}  # keep\n",
        "p: {a: [1, 2]}\n",
        Some("p: {a: [1], b: 2}\n"),
        "p: {a: [1, 2]}  # keep\n",
    );
}

#[test]
fn addition_to_a_file_with_no_final_line_break() {
    yaml_golden_settles("a: 1  # c", "b: 2\n", None, "a: 1  # c\nb: 2\n");
}

#[test]
fn addition_after_a_comment_closing_a_file_that_ends_in_a_block_scalar() {
    yaml_golden_settles(
        "m:\n  s: |\n    text\n  # c",
        "z: 2\n",
        None,
        "m:\n  s: |\n    text\n  # c\nz: 2\n",
    );
}

#[test]
fn a_key_past_1024_characters_is_added_explicitly_and_settles() {
    let long = "k".repeat(1025);
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "a: 1  # keep\n").unwrap();
    fs::write(&desired, format!("? {long}\n: [1]\n")).unwrap();
    let args = ["yaml", target.to_str().unwrap(), desired.to_str().unwrap()];
    assert!(run(&args).status.success());
    let expected = format!("a: 1  # keep\n? {long}\n:\n  - 1\n");
    assert_eq!(fs::read_to_string(&target).unwrap(), expected);
    assert!(run(&args).status.success());
    assert_eq!(fs::read_to_string(&target).unwrap(), expected);
    assert_eq!(
        run(&[&args[..], &["--check"]].concat()).status.code(),
        Some(0)
    );
}

#[test]
fn top_level_addition_keeps_existing_comment() {
    yaml_golden("a: 1  # c\n", "z: 9\n", None, "a: 1  # c\nz: 9\n");
}

#[test]
fn nested_addition_into_existing_parent() {
    yaml_golden(
        "sec:\n  a: 1  # x\n",
        "sec:\n  b: 2\n",
        None,
        "sec:\n  a: 1  # x\n  b: 2\n",
    );
}

#[test]
fn nested_addition_new_subtree() {
    yaml_golden(
        "a: 1\n",
        "new:\n  deep: 2\n",
        None,
        "a: 1\nnew:\n  deep: 2\n",
    );
}

#[test]
fn block_scalar_is_preserved_through_a_sibling_change() {
    yaml_golden(
        "script: |\n  line1\n  line2\na: 1\n",
        "a: 2\n",
        None,
        "script: |\n  line1\n  line2\na: 2\n",
    );
}

#[test]
fn block_scalar_value_is_replaced_whole() {
    for header in ["|", ">", "|-", ">+"] {
        yaml_golden(
            &format!("# top\nscript: {header}  # run\n  line1\n\n  line2\n\na: 1\n"),
            "script: echo hi\n",
            None,
            "# top\nscript: echo hi  # run\n\na: 1\n",
        );
    }
    yaml_golden(
        "a: 1\nscript: |\n  old\n",
        "script: |\n  new\n",
        None,
        "a: 1\nscript: \"new\\n\"\n",
    );
}

#[test]
fn an_empty_value_is_set_in_place() {
    yaml_golden(
        "a:  # set me\nsrv:\n  proxy:\n  port: 80\n",
        "a: 5\nsrv:\n  proxy: x\n",
        None,
        "a: 5  # set me\nsrv:\n  proxy: x\n  port: 80\n",
    );
    yaml_golden(
        "? c # keep\na: &e # keep\nb: !!str # keep\n",
        "a: true\nb: 2\nc: 3\n",
        None,
        "? c # keep\n: 3\na: true # keep\nb: 2 # keep\n",
    );
}

#[test]
fn an_empty_value_in_a_flow_mapping_is_set_in_place() {
    yaml_golden_settles(
        "x: {a: &e , b: !!str , c, d: 4}  # keep\n",
        "x:\n  a: 1\n  b: 2\n  c: 3\n",
        None,
        "x: {a: 1 , b: 2 , c: 3, d: 4}  # keep\n",
    );
    yaml_golden_settles(
        "{\"d\": 4, \"c\"}\n",
        "c: [1, two]\n",
        None,
        "{\"d\": 4, \"c\": [1, \"two\"]}\n",
    );
    yaml_golden_settles(
        "{d: 4, a: &e}\n",
        "a: 1\nb: 2\n",
        None,
        "{d: 4, a: 1, b: 2}\n",
    );
}

#[test]
fn a_scalar_replaced_in_json_read_as_yaml_stays_json() {
    yaml_golden(
        "{\"a\": 1, \"b\": \"s\", \"c\": 2}\n",
        "b: t\nc: null\n",
        None,
        "{\"a\": 1, \"b\": \"t\", \"c\": null}\n",
    );
}

#[test]
fn a_block_scalar_that_opens_with_a_flow_character_is_edited_like_any_other() {
    let target = "data:\n  app.json: |\n    {\"debug\": false}\n";
    yaml_golden_settles(
        target,
        "data: {x: 1}\ntop: 1\n",
        None,
        "data:\n  app.json: |\n    {\"debug\": false}\n  x: 1\ntop: 1\n",
    );
    yaml_golden_settles(
        target,
        "data: {app.json: off}\n",
        None,
        "data:\n  app.json: \"off\"\n",
    );
    for opening in ["{", "}", "[", "]", ",", "{{ x }}"] {
        let target = format!("a: 1\nb: >\n  {opening} t\n\nc:\n  - |\n    {opening}\n");
        yaml_golden_settles(
            &target,
            "a: 1\n",
            Some(&target.replace("a: 1\n", "")),
            "a: 1\n",
        );
        yaml_golden_settles(&target, "d: 1\n", None, &format!("{target}d: 1\n"));
    }
}

#[test]
fn a_block_scalar_below_its_colons_line_is_replaced() {
    yaml_golden_settles(
        "k:  # c\n  &a |-  # d\n    t\nz: 1\n",
        "k: x\n",
        None,
        "k:  # c\n  &a x  # d\nz: 1\n",
    );
}

#[test]
fn a_quoted_value_replaced_keeps_the_comment_on_its_line() {
    yaml_golden_settles(
        "k: \"x \\\" # y\"  # note\nj: 'it''s # z' # kept\nl: [\"a\"]\n",
        "k: z\nj: 5\n",
        None,
        "k: z  # note\nj: 5 # kept\nl: [\"a\"]\n",
    );
    yaml_golden_settles("k:\n  \"x\"  # note\n", "k: z\n", None, "k:\n  z  # note\n");
}

#[test]
fn a_key_added_after_a_quoted_value_in_a_flow_mapping() {
    yaml_golden_settles(
        "m: {\n  a: \"x\" # c\n }\n",
        "m: {b: 1}\n",
        None,
        "m: {\n  a: \"x\", # c\n  b: 1\n }\n",
    );
    yaml_golden_settles(
        "{ \"a\": \"x\" }\n",
        "b: y\n",
        None,
        "{ \"a\": \"x\", \"b\": \"y\" }\n",
    );
}

#[test]
fn a_mapping_that_repeats_a_key_is_edited_at_its_last_entry() {
    for (target, desired, base, expected) in [
        (
            "{\"b\":1,\"a\":1,\"b\":2}\n",
            "c: 1\n",
            None,
            "{\"b\":1,\"a\":1,\"b\":2,\"c\":1}\n",
        ),
        (
            "{\"b\":1,\"a\":1,\"b\":2}\n",
            "a: 2\nb: 3\n",
            None,
            "{\"b\":1,\"a\":2,\"b\":3}\n",
        ),
        (
            "{\"b\":1,\"a\":1,\"b\":2}\n",
            "a: 1\n",
            Some("a: 1\nb: 2\n"),
            "{\"a\":1}\n",
        ),
        (
            "x: {\n  b: 1,\n  a: 1,\n  b: {p: 1},\n}\n",
            "x: {a: 2, b: {q: 1}, c: 1}\n",
            None,
            "x: {\n  b: 1,\n  a: 2,\n  b: {p: 1, q: 1},\n  c: 1,\n}\n",
        ),
        (
            "b: 1  # one\na: 1\n\"b\": 2\n",
            "a: 1\n",
            Some("b: 2\n"),
            "a: 1\n",
        ),
        (
            "b: 1\na: 1\nb: 2\n",
            "b: [3]\nc: 1\n",
            None,
            "b: 1\na: 1\nb:\n  - 3\nc: 1\n",
        ),
    ] {
        yaml_golden_settles(target, desired, base, expected);
    }
}

#[test]
fn a_bool_or_null_in_any_case_the_schema_names_is_not_a_string() {
    yaml_golden_settles(
        "l:\n  - True\n  - Null\nn: FALSE\nz: &a\n",
        "l: [true, null, x]\nn: false\nz: null\n",
        Some("l: [true, null]\n"),
        "l:\n  - True\n  - Null\n  - x\nn: FALSE\nz: &a\n",
    );
    yaml_golden("k: True\nz: 1\n", "z: 1\n", Some("k: true\n"), "z: 1\n");
    yaml_golden_settles(
        "z: 1\n",
        "k: TRUE\nm: Null\n",
        None,
        "z: 1\nk: true\nm: ~\n",
    );
    yaml_golden_settles(
        "True: 1\n",
        "\"true\": 2\n\"false\": 3\n",
        None,
        "True: 2\nfalse: 3\n",
    );
}

#[test]
fn a_bool_an_earlier_release_wrote_as_a_string_is_set_again() {
    yaml_golden_settles("k: \"True\"\n", "k: True\n", Some("k: True\n"), "k: true\n");
}

#[test]
fn a_record_is_matched_by_a_bool_or_null_in_any_case() {
    let written = applies_then_settles(
        "yaml",
        b"l:\n  - on: True\n    v: 1\n",
        b"l:\n  - on: true\n    v: 2\n",
        &["--merge-key", "on"],
        "~ l: [{\"on\":true,\"v\":1}] => [{\"on\":true,\"v\":2}]\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "l:\n  - on: True\n    v: 2\n"
    );
}

#[test]
fn a_null_key_is_refused_however_it_is_written() {
    for target in [
        "Null: 1\n",
        "{a: 1, &x }\n",
        "{a: 1, &x : 2}\n",
        "? &x\n: 1\n",
    ] {
        let err = yaml_stderr(target, Side::Target);
        assert!(err.contains("a null mapping key"), "{target:?}: {err}");
    }
}

#[test]
fn a_string_that_ends_in_a_dash_is_quoted_in_a_flow_mapping() {
    yaml_golden_settles(
        "{a: 1}\n",
        "cmd: tar xf -\nl: [\"x -\", y-]\n",
        None,
        "{a: 1, cmd: \"tar xf -\", l: [\"x -\", y-]}\n",
    );
    yaml_golden_settles("a: 1\n", "cmd: tar xf -\n", None, "a: 1\ncmd: tar xf -\n");
}

// ----- lists edited in place -----

/// [`yaml_golden_settles`] with `--merge-key name`.
fn yaml_keyed_golden(target: &str, desired: &str, base: Option<&str>, expected: &str) {
    yaml_golden_keyed_by("name", target, desired, base, expected);
}

/// [`yaml_golden_settles`] with `--merge-key key`.
fn yaml_golden_keyed_by(
    key: &str,
    target: &str,
    desired: &str,
    base: Option<&str>,
    expected: &str,
) {
    let fx = Fixture::new("yaml");
    fs::write(fx.target(), target).unwrap();
    fs::write(fx.desired(), desired).unwrap();
    let paths = [fx.target(), fx.desired(), fx.base()].map(|path| path.display().to_string());
    let mut args = vec!["yaml", "--merge-key", key, &paths[0], &paths[1]];
    if let Some(base) = base {
        fs::write(fx.base(), base).unwrap();
        args.push(&paths[2]);
    }
    for _ in 0..2 {
        let out = run(&args);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(fs::read_to_string(fx.target()).unwrap(), expected);
    }
    args.push("--check");
    assert_eq!(run(&args).status.code(), Some(0));
}

/// Elements that YAML 1.1 readers take for something the text config-graft would
/// write is not, with comments, an anchor and an alias.
const APPS_JOBS: &str = "\
base: &base  # shared
  restart: always
jobs:  # all of them
  # the app's own
  - name: app  # one
    <<: *base
    mode: 0440
    enabled: yes
    on: 2020-05-15

    script: |
      {run} # not a comment
  -
    # under a dash
    name: 'other'
    ports: [ 80, 0443, ]  # two
  - &last [a, [1:30]]
";

#[test]
fn a_list_that_grows_keeps_its_elements_as_written() {
    let expected = format!("{APPS_JOBS}  - name: new\n    mode: 7\n");
    let desired = "jobs: [{name: new, mode: 7}]\n";
    yaml_golden_settles(APPS_JOBS, desired, None, &expected);
    let records = APPS_JOBS.replace("  - &last [a, [1:30]]\n", "");
    let expected = format!("{records}  - name: new\n    mode: 7\n");
    yaml_keyed_golden(&records, desired, None, &expected);
    yaml_golden_settles(
        "a: &a 1\nl: [ 0440 ,yes, *a ]\n",
        "l: [x]\n",
        None,
        "a: &a 1\nl: [ 0440 ,yes, *a ,x ]\n",
    );
}

#[test]
fn a_comment_indented_deeper_than_an_element_goes_where_the_element_does() {
    let target = "l:\n  - a\n      # why a\n  - b  # b\n  - n: 1\n\n    # o: 2\n";
    for (desired, expected) in [
        (
            "l: [b, {n: 1}]\n",
            "l:\n  - b  # b\n  - n: 1\n\n    # o: 2\n",
        ),
        (
            "l: [b, {n: 1}, a]\n",
            "l:\n  - b  # b\n  - n: 1\n\n    # o: 2\n  - a\n      # why a\n",
        ),
        (
            "l: [a, w, b, {n: 1}, z]\n",
            "l:\n  - a\n      # why a\n  - w\n  - b  # b\n  - n: 1\n\n    # o: 2\n  - z\n",
        ),
    ] {
        yaml_golden_settles(target, desired, Some("l: [a, b, {n: 1}]\n"), expected);
    }
}

#[test]
fn a_list_beside_multibyte_text_is_edited_in_place() {
    yaml_golden_settles(
        "\u{feff}# \u{65e5}\u{672c}\r\nl\u{e9}:  # \u{1f600}\r\n  - '\u{e9}' # \u{e9}\r\n  - &\u{fc} {k\u{e9}: \u{1f600}}\r\n  - \u{672c}\r\n  - [\u{e9}, x, *\u{fc} ]\r\n",
        "l\u{e9}: [\u{672c}, \u{e9}, {k\u{e9}: \u{1f600}}, [\u{e9}, {k\u{e9}: \u{1f600}}, \u{fc}], \u{e8}]\n",
        Some("l\u{e9}: [\u{e9}, {k\u{e9}: \u{1f600}}, \u{672c}]\n"),
        "\u{feff}# \u{65e5}\u{672c}\r\nl\u{e9}:  # \u{1f600}\r\n  - \u{672c}\r\n  - '\u{e9}' # \u{e9}\r\n  - &\u{fc} {k\u{e9}: \u{1f600}}\r\n  - [\u{e9}, x, *\u{fc} ]\r\n  - - \u{e9}\r\n    - k\u{e9}: \u{1f600}\r\n    - \u{fc}\r\n  - \u{e8}\r\n",
    );
}

#[test]
fn what_follows_a_scalar_that_keeps_blank_lines_is_edited_with_the_blank_lines_below_it() {
    yaml_keyed_golden(
        "l:\n  - name: a\n    s: |+\n      x\n    v: 1\n\n  - name: b\n  - name: c\n",
        "l: [{name: b}, {name: c}, {name: a, s: \"x\\n\"}]\n",
        Some("l: [{name: a, s: \"x\\n\", v: 1}, {name: b}, {name: c}]\n"),
        "l:\n  - name: b\n  - name: c\n  - name: a\n    s: |+\n      x\n",
    );
    for (target, desired, base, expected) in [
        (
            "a: |+\n  x\nb: 1\n\n",
            "a: \"x\\n\"\nc: 2\n",
            "a: \"x\\n\"\nb: 1\n",
            "a: |+\n  x\nc: 2\n",
        ),
        (
            "k: >+\n  a\nz: 1\n\ny: 2\n",
            "y: 2\n",
            "z: 1\ny: 2\n",
            "k: >+\n  a\ny: 2\n",
        ),
        ("k: |+\n  a\nz: 1", "m: 1\n", "z: 1\n", "k: |+\n  a\nm: 1\n"),
        ("k: a\nz: 1", "m: 1\n", "z: 1\n", "k: a\nm: 1\n"),
        (
            "p:\n  a: |+\n    x\n  b: 1\n\n",
            "p: {a: \"x\\n\"}\nq: 2\n",
            "p: {a: \"x\\n\", b: 1}\n",
            "p:\n  a: |+\n    x\nq: 2\n",
        ),
        (
            "l:\n  - a\n\n  - b\n  - |+\n    t\n",
            "l: [a, \"t\\n\", b]\n",
            "l: [a, b, \"t\\n\"]\n",
            "l:\n  - a\n\n  - |+\n    t\n  - b\n",
        ),
        (
            "l:\n  - |+\n    t\n  - b\n\n  - c\n\n\nz: 1\n",
            "l: [\"t\\n\"]\n",
            "l: [\"t\\n\", b, c]\n",
            "l:\n  - |+\n    t\nz: 1\n",
        ),
    ] {
        yaml_golden_settles(target, desired, Some(base), expected);
    }
    for (tail, base) in [
        ("", "l: [{name: r, a: \"x\\n\", b: 1}]\n"),
        (
            "  - name: c\n",
            "l: [{name: r, a: \"x\\n\", b: 1}, {name: c}]\n",
        ),
    ] {
        let desired = base.replace(", b: 1}", "}, {name: d}");
        yaml_keyed_golden(
            &format!("l:\n  - name: r\n    a: |+\n      x\n    b: 1\n\n{tail}"),
            &desired,
            Some(base),
            &format!("l:\n  - name: r\n    a: |+\n      x\n  - name: d\n{tail}"),
        );
    }
}

#[test]
fn an_element_is_added_beside_one_dropped_from_the_middle_of_a_line() {
    yaml_golden_settles(
        "k: [a, {\n  b: 1},\n  c]\n",
        "k: [a, x, c]\n",
        Some("k: [a, {b: 1}, c]\n"),
        "k: [a,\n  x,\n  c]\n",
    );
}

#[test]
fn a_record_the_merge_changes_keeps_its_other_entries_as_written() {
    let records = APPS_JOBS.replace("  - &last [a, [1:30]]\n", "");
    yaml_keyed_golden(
        &records,
        "jobs:\n  - {name: app, enabled: false, user: root}\n  - {name: other, ports: [8080]}\n",
        Some("jobs:\n  - {name: app, enabled: x, script: \"{run} # not a comment\\n\"}\n  - {name: other}\n"),
        &records
            .replace("    enabled: yes\n", "    enabled: false\n")
            .replace(
                "    script: |\n      {run} # not a comment\n",
                "    user: root\n",
            )
            .replace("[ 80, 0443, ]", "[ 80, 0443, 8080, ]"),
    );
}

#[test]
fn a_key_below_a_scalar_that_keeps_blank_lines_goes_with_the_blank_lines_after_it() {
    let target = "a: |+\n  text\n\nb: 1\n\n\n\nc: 1\n\n# about d\nd: 1\n";
    yaml_prune_golden(
        target,
        "a: \"text\\n\\n\"\nd: 1\n",
        "a: |+\n  text\n\n# about d\nd: 1\n",
    );
}

#[test]
fn a_changed_record_is_the_one_with_its_key_whatever_else_it_shares() {
    yaml_keyed_golden(
        "l:\n  - image: x  # a's\n    name: a\n  - image: y  # b's, do not touch\n    name: b\n    m: 0440\n",
        "l: [{name: a, image: y}, {name: b, image: z}]\n",
        Some("l: [{name: a, image: x}, {name: b, image: y}]\n"),
        "l:\n  - image: \"y\"  # a's\n    name: a\n  - image: z  # b's, do not touch\n    name: b\n    m: 0440\n",
    );
    for (one, other) in [("1.5", "2.5"), ("True", "FALSE"), ("7", "0x8"), ("~", "x")] {
        yaml_golden_keyed_by(
            "at.on",
            &format!("l:\n  - v: 1  # one's\n    at: {{on: {one}}}\n  - v: 2  # other's\n    at: {{on: {other}}}\n    m: 0440\n"),
            &format!("l: [{{at: {{on: {one}}}, v: 2}}, {{at: {{on: {other}}}, v: 3}}]\n"),
            Some(&format!("l: [{{at: {{on: {one}}}, v: 1}}, {{at: {{on: {other}}}, v: 2}}]\n")),
            &format!("l:\n  - v: 2  # one's\n    at: {{on: {one}}}\n  - v: 3  # other's\n    at: {{on: {other}}}\n    m: 0440\n"),
        );
    }
    // Inside a record, a list is looked up by its path from there.
    yaml_golden_keyed_by(
        "l=name",
        "l:\n  - name: a\n    l:\n      - v: 1  # c\n        name: b\n        m: 0440\n",
        "l: [{name: a, l: [{name: b, v: 2}]}]\n",
        None,
        "l:\n  - name: a\n    l:\n      - v: 2  # c\n        name: b\n        m: 0440\n",
    );
}

#[test]
fn a_record_that_goes_takes_its_comments_though_a_new_one_is_like_it() {
    let target = "l:\n  - name: web  # the web server\n    image: nginx\n  - name: db\n";
    let desired = "l: [{name: proxy, image: nginx}, {name: db}]\n";
    let base = "l: [{name: web, image: nginx}, {name: db}]\n";
    let expected = "l:\n  - name: proxy\n    image: nginx\n  - name: db\n";
    yaml_golden_settles(target, desired, Some(base), expected);
    yaml_keyed_golden(target, desired, Some(base), expected);
}

#[test]
fn a_changed_record_is_edited_only_where_the_merge_made_it_from_one() {
    let merged = |target: &str, desired: &str, base: &str| {
        let fx = Fixture::new("yaml");
        fs::write(fx.target(), target).unwrap();
        fs::write(fx.desired(), desired).unwrap();
        fs::write(fx.base(), base).unwrap();
        let paths = [fx.target(), fx.desired(), fx.base()].map(|path| path.display().to_string());
        let args = ["yaml", "--merge-key", "name"].into_iter();
        let out = run(&args
            .chain(paths.iter().map(String::as_str))
            .collect::<Vec<_>>());
        assert!(out.status.success(), "{out:?}");
        fs::read_to_string(fx.target()).unwrap()
    };
    // DESIRED holds one record under the key, so the merge keeps TARGET's first.
    assert_eq!(
        merged(
            "l:\n  - name: a  # one\n    v: 1\n    m: 0440\n  - name: a  # two\n    v: 3\n  - name: b  # b\n    v: 0440\n",
            "l: [{name: a, v: 3}, {name: b, w: 1}]\n",
            "l: []\n",
        ),
        "l:\n  - name: a  # one\n    v: 3\n    m: 0440\n  - name: b  # b\n    v: 0440\n    w: 1\n"
    );
    // It holds two, so neither is TARGET's changed.
    assert_eq!(
        merged(
            "l:\n  - name: a  # three\n    v: 3\n",
            "l: [{name: a, v: 1}, {name: a, v: 2}]\n",
            "l: [{name: a, v: 2}, {name: a, v: 3}]\n",
        ),
        "l:\n  - name: a\n    v: 1\n  - name: a\n    v: 2\n"
    );
    // Those that stay as they were keep their text, in order.
    assert_eq!(
        merged(
            "l:\n  - name: a  # one\n    v: 0440\n  - name: a  # two\n    v: 2\n  - name: a  # three\n    v: 0440\n",
            "l: [{name: a, v: 440}, {name: a, v: 2}, {name: a, v: 440}, {name: a, v: 5}]\n",
            "l: [{name: a, v: 440}, {name: a, v: 2}, {name: a, v: 440}]\n",
        ),
        "l:\n  - name: a  # one\n    v: 0440\n  - name: a  # two\n    v: 2\n  - name: a  # three\n    v: 0440\n  - name: a\n    v: 5\n"
    );
}

#[test]
fn a_keyed_list_inside_a_record_is_edited_wherever_the_record_ends_up() {
    let inner = "    in:\n      - name: q  # q\n        m: 0440\n        v: ";
    for (target, desired, base, expected) in [
        // An element before the record goes, so the record stands elsewhere than before.
        (
            format!("l:\n  - name: gone\n  - name: a\n{inner}1\n"),
            "l: [{name: a, in: [{name: q, v: 2}]}]\n",
            "l: [{name: gone}, {name: a}]\n",
            format!("l:\n  - name: a\n{inner}2\n"),
        ),
        // The record moves.
        (
            format!("l:\n  - name: a\n{inner}1\n  - name: b\n  - name: c\n"),
            "l: [{name: b}, {name: c}, {name: a, in: [{name: q, v: 2}]}]\n",
            "l: [{name: a}, {name: b}, {name: c}]\n",
            format!("l:\n  - name: b\n  - name: c\n  - name: a\n{inner}2\n"),
        ),
        // Another list changed before this one.
        (
            format!("k:\n  - name: a\n{inner}1\nl:\n  - name: a\n{inner}1\n"),
            "k: [{name: a, in: [{name: q, v: 2}]}]\nl: [{name: a, in: [{name: q, v: 2}]}]\n",
            "{}\n",
            format!("k:\n  - name: a\n{inner}2\nl:\n  - name: a\n{inner}2\n"),
        ),
        // The list is written again, for what follows its unended block scalar.
        (
            format!("l:\n  - name: gone\n  - name: a\n{inner}1\n  - name: z\n    s: |\n      t"),
            "l: [{name: a, in: [{name: q, v: 2}]}, {name: new}]\n",
            "l: [{name: gone}, {name: a}]\n",
            format!(
                "l:\n  - name: a\n{}2\n  - name: z\n    s: t\n  - name: new\n",
                inner.replace("  # q", "")
            ),
        ),
        // The record itself is written again: it moves, and its scalar would not end.
        (
            format!("l:\n  - name: b  # b\n  - name: a\n{inner}1\n    s: |\n      t"),
            "l: [{name: a, in: [{name: q, v: 2}]}, {name: b}]\n",
            "l: [{name: b}, {name: a}]\n",
            format!(
                "l:\n  - name: a\n{}2\n    s: t\n  - name: b  # b\n",
                inner.replace("  # q", "")
            ),
        ),
    ] {
        yaml_keyed_golden(&target, desired, Some(base), &expected);
    }
}

#[test]
fn the_repeats_of_a_list_keep_their_text_in_order() {
    for (target, desired, base, expected) in [
        (
            "l: [0, 0, 0440, 0]  # c\n",
            "l: [0, 0, 440, 0, 5]\n",
            "l: [0, 0, 440, 0]\n",
            "l: [0, 0, 0440, 0, 5]  # c\n",
        ),
        (
            "l:\n  - 0  # one\n  - 0  # two\n  - x\n  - 0  # three\n",
            "l: [0, 0, 0]\n",
            "l: [0, 0, x, 0]\n",
            "l:\n  - 0  # one\n  - 0  # two\n  - 0  # three\n",
        ),
        (
            "l:\n  - 0  # one\n  - x\n  - 0  # two\n",
            "l: [0, 0, 0, x]\n",
            "l: [0, x, 0]\n",
            "l:\n  - 0  # one\n  - 0  # two\n  - 0\n  - x\n",
        ),
        (
            "l:\n  - 0440  # one\n  - 1\n  - 440  # two\n",
            "l: [1, 440]\n",
            "l: [440, 1, 440]\n",
            "l:\n  - 1\n  - 0440  # one\n",
        ),
        (
            "l:\n  - &a x  # one\n  - y\n  - x  # two\nk: *a\n",
            "l: [y, x]\nk: x\n",
            "l: [x, y, x]\nk: x\n",
            "l:\n  - y\n  - &a x  # one\nk: *a\n",
        ),
    ] {
        yaml_golden_settles(target, desired, Some(base), expected);
    }
}

#[test]
fn an_alias_written_as_its_value_keeps_the_comment_on_its_line() {
    yaml_keyed_golden(
        "d: &d {x: 1}\nl:\n  - name: a\n    env: *d # shared env\n    m: 1 # mm\n",
        "l: [{name: a, env: {x: 2}}]\n",
        None,
        "d: &d {x: 1}\nl:\n  - name: a\n    env: # shared env\n      x: 2\n    m: 1 # mm\n",
    );
    yaml_golden_settles(
        "a: &a [1]\nb: *a # same as a\n",
        "b: [1, 2]\n",
        None,
        "a: &a [1]\nb: # same as a\n  - 1\n  - 2\n",
    );
}

#[test]
fn a_list_in_a_file_broken_by_bare_carriage_returns_is_edited_line_by_line() {
    yaml_golden_settles(
        "x: 1 # x\rl:\n  - a # a\r  # own\r  - b\n  - c\n",
        "l: [a, c, d]\n",
        Some("l: [a, b, c]\n"),
        "x: 1 # x\rl:\n  - a # a\r  # own\r  - c\n  - d\n",
    );
}

#[test]
fn an_element_goes_with_its_lines_and_leaves_the_comments_above_it() {
    for (target, desired, base, expected) in [
        (
            "l:\n  # about a\n  - a  # one\n  # about b\n  - b\n",
            "l: [b]\n",
            "l: [a, b]\n",
            "l:\n  # about a\n  # about b\n  - b\n",
        ),
        (
            "l:\n- k:\n    p: 1\n    # under p\n- b\n",
            "l: [b]\n",
            "l: [{k: {p: 1}}, b]\n",
            "l:\n- b\n",
        ),
        (
            "l:\n  - a\n  - |+\n    text\n\n  - b\n\n  - c\n",
            "l: [a, \"text\\n\\n\", c]\n",
            "l: [a, \"text\\n\\n\", b, c]\n",
            "l:\n  - a\n  - |+\n    text\n\n  - c\n",
        ),
        ("l:\n  - a\n  - b", "l: [a]\n", "l: [a, b]\n", "l:\n  - a\n"),
        (
            "l: [\n  a,  # one\n  b,  # two\n  c\n]\n",
            "l: [a, b]\n",
            "l: [a, b, c]\n",
            "l: [\n  a,  # one\n  b  # two\n]\n",
        ),
        (
            "l: [a, [b, c], d]  # keep\n",
            "l: [a, d]\n",
            "l: [a, [b, c], d]\n",
            "l: [a, d]  # keep\n",
        ),
    ] {
        yaml_golden_settles(target, desired, Some(base), expected);
    }
}

#[test]
fn a_new_element_goes_after_the_one_before_it() {
    for (target, desired, expected) in [
        (
            "l:  # list\n  # about b\n  - b\n  - d\n",
            "l: [a, b, c, d, {e: 1}]\n",
            "l:  # list\n  - a\n  # about b\n  - b\n  - c\n  - d\n  - e: 1\n",
        ),
        (
            "l: &x\n    - b\nz: *x\n",
            "l: [[a, c], b]\nz: 1\n",
            "l: &x\n    - - a\n      - c\n    - b\nz: 1\n",
        ),
        (
            "l:\n  &x\n  - b\n",
            "l: [a, b]\n",
            "l:\n  &x\n  - a\n  - b\n",
        ),
        ("l:\n  - a", "l: [a, b]\n", "l:\n  - a\n  - b\n"),
        (
            "l: [b, d]\n",
            "l: [a, b, c, d, e]\n",
            "l: [a, b, c, d, e]\n",
        ),
        (
            "l: [\n  b,  # two\n  d\n]\n",
            "l: [a, b, c, d]\n",
            "l: [\n  a,\n  b,  # two\n  c,\n  d\n]\n",
        ),
        (
            "l: [b,\n    d]\n",
            "l: [a, b, c, d]\n",
            "l: [a, b,\n    c,\n    d]\n",
        ),
        (
            "l: [\n  b\n  , d\n]\n",
            "l: [b, c, d]\n",
            "l: [\n  b,\n  c,\n  d\n]\n",
        ),
        (
            "{\"l\": [{\"n\": 1}]}\n",
            "l: [{n: 1}, {n: x, m: null}]\n",
            "{\"l\": [{\"n\": 1}, {\"n\": \"x\", \"m\": null}]}\n",
        ),
        (
            "l:\r\n  - a\r\n  - b\r\n",
            "l: [a, {c: 1, d: 2}, b]\n",
            "l:\r\n  - a\r\n  - c: 1\r\n    d: 2\r\n  - b\r\n",
        ),
    ] {
        yaml_golden_settles(target, desired, None, expected);
    }
}

#[test]
fn the_first_element_of_a_list_that_starts_on_a_dash_or_colon_is_edited() {
    let nested = "l:\n  - - a  # one\n    # about b\n    - b\n    - c\n";
    let keyed = "l:\n  - name: x\n    k:\n      - - a  # one\n        # about b\n        - b\n        - c\n";
    yaml_golden_settles(
        "? k\n: - a  # one\n  # about b\n  - b\n  - c\n",
        "k: [b, c]\n",
        Some("k: [a, b, c]\n"),
        "? k\n:\n  # about b\n  - b\n  - c\n",
    );
    yaml_golden_settles(
        "? k\n: - a\n  - b\n  - c\n",
        "k: [z, c]\n",
        Some("k: [a, b, c]\n"),
        "? k\n: - z\n  - c\n",
    );
    yaml_golden_settles(
        "? k\n: - a\n  - b\n",
        "k: [{p: 1, q: 2}, z]\n",
        Some("k: [a, b]\n"),
        "? k\n: - p: 1\n    q: 2\n  - z\n",
    );
    yaml_golden_settles(
        "? k\n: - a  # one\n  # about b\n  - b\n",
        "k: [z]\n",
        Some("k: [a, b]\n"),
        "? k\n: - z\n  # about b\n",
    );
    yaml_golden_settles(
        "? k\n: - a\n  - b\n",
        "k: [z, a, b]\n",
        None,
        "? k\n: - z\n  - a\n  - b\n",
    );
    yaml_golden_settles(nested, "l: [z]\n", None, &format!("{nested}  - z\n"));
    yaml_keyed_golden(
        keyed,
        "l: [{name: x, k: [z]}]\n",
        None,
        &format!("{keyed}      - z\n"),
    );
    yaml_keyed_golden(
        "l:\n  - gone: 1  # one\n    # about name\n    name: x\n    k: 0440\n",
        "l: [{name: x}]\n",
        Some("l: [{gone: 1, name: x}]\n"),
        "l:\n  -\n    # about name\n    name: x\n    k: 0440\n",
    );
}

#[test]
fn an_element_the_result_orders_otherwise_moves_as_it_is_written() {
    for (target, desired, base, expected) in [
        (
            "l:\n  - {a: 0440}  # one\n  # about b\n  - b: yes  # two\n    c: |\n      text\n  - d\n",
            "l: [{b: \"yes\", c: \"text\\n\"}, d, {a: 440}]\n",
            "l: [{a: 440}, {b: \"yes\", c: \"text\\n\"}, d]\n",
            "l:\n  # about b\n  - b: yes  # two\n    c: |\n      text\n  - d\n  - {a: 0440}  # one\n",
        ),
        (
            "l: [\n  0440,  # one\n  b,  # two\n  c\n]\n",
            "l: [b, c, 440]\n",
            "l: [440, b, c]\n",
            "l: [\n  b,  # two\n  c,\n  0440  # one\n]\n",
        ),
        (
            "l:\n  - a\n  - b\n  - c: 0440  # c",
            "l: [{c: 440}, a, b]\nz: 1\n",
            "l: [a, b, {c: 440}]\n",
            "l:\n  - c: 0440  # c\n  - a\n  - b\nz: 1\n",
        ),
        (
            "l:\n  - 0440  # c\n  - |\n    text",
            "l: [text, 440]\n",
            "l: [440, text]\n",
            "l:\n  - text\n  - 0440  # c\n",
        ),
        (
            "l: [{a: &a 1, b: *a }, x, y]\n",
            "l: [x, y, {a: 1, b: 1}]\n",
            "l: [{a: 1, b: 1}, x, y]\n",
            "l: [x, y, {a: &a 1, b: *a }]\n",
        ),
        (
            "l:\n  - a\n  - |\n    text",
            "l: [a]\nz: 1\n",
            "l: [a, text]\n",
            "l:\n  - a\nz: 1\n",
        ),
        (
            "l: [\n  a, b, # c\n  d, e\n]\n",
            "l: [a, d, e, b]\n",
            "l: [a, b, d, e]\n",
            "l: [\n  a,\n  d, e,\n  b # c\n]\n",
        ),
        (
            "l: [0440, b, c]\n",
            "l: [b, 440, c]\n",
            "l: [440, b, c]\n",
            "l: [b, 0440, c]\n",
        ),
    ] {
        yaml_golden_settles(target, desired, Some(base), expected);
    }
    yaml_keyed_golden(
        "l:\n  - name: a\n    m: 0440  # c\n    v: 1\n  - name: b\n  - name: c\n",
        "l: [{name: b}, {name: c}, {name: a, v: 2}]\n",
        Some("l: [{name: a, v: 1}, {name: b}, {name: c}]\n"),
        "l:\n  - name: b\n  - name: c\n  - name: a\n    m: 0440  # c\n    v: 2\n",
    );
}

#[test]
fn an_alias_left_without_its_anchor_is_written_as_its_value() {
    for (target, desired, base, expected) in [
        (
            "l:\n  - &a {m: 0440, on: yes}\n  - <<: *a  # c\n    k: 0644\n  - z\n",
            "l: [{\"<<\": {m: 440, on: \"yes\"}, k: 644}, z]\n",
            "l: [{m: 440, on: \"yes\"}, {\"<<\": {m: 440, on: \"yes\"}, k: 644}, z]\n",
            "l:\n  - <<:  # c\n      m: 0440\n      on: yes\n    k: 0644\n  - z\n",
        ),
        (
            "b: &b {m: 0440}\nl:\n  - <<: *b\n  - z  # c\n",
            "l: [z, x]\n",
            "b: {m: 440}\nl: [z]\n",
            "l:\n  - <<:\n      m: 0440\n  - z  # c\n  - x\n",
        ),
        (
            "l:\n  - &a 0440\n  - [*a , x]  # c\n",
            "l: [[440, x], 440]\n",
            "l: [440, [440, x]]\n",
            "l:\n  - [0440 , x]  # c\n  - &a 0440\n",
        ),
        (
            "l: [&a 1, x, {k: *a }]  # c\n",
            "l: [{k: 1}, x, 1]\n",
            "l: [1, x, {k: 1}]\n",
            "l: [{k: 1 }, x, &a 1]  # c\n",
        ),
        (
            "l: [&a 1, {k: *a }, x]\n",
            "l: [{k: 1}, x, 1]\n",
            "l: [1, {k: 1}, x]\n",
            "l: [{k: 1 }, x, &a 1]\n",
        ),
        (
            "l: [&a 1, x, y, {k: *a , l: &b 2, m: *b }, z]\n",
            "l: [x, y, 1, z, {k: 1, l: 2, m: 2}]\n",
            "l: [1, x, y, {k: 1, l: 2, m: 2}, z]\n",
            "l: [x, y, &a 1, z, {k: *a , l: &b 2, m: *b }]\n",
        ),
        (
            "l: [[&a 1], x, *a ]  # c\n",
            "l: [1, [1], x]\n",
            "l: [[1], x, 1]\n",
            "l: [1, [&a 1], x ]  # c\n",
        ),
        (
            "l:\n  - x\n  - &a 0440\n  - k: *a  # c\n",
            "l: [{k: 440}, x, 440]\n",
            "l: [x, 440, {k: 440}]\n",
            "l:\n  - k: 0440  # c\n  - x\n  - &a 0440\n",
        ),
        (
            "l:\n  - &a 1\n  - x\n  - *a\n  - &c [*a , y]\n  - *c  # c\n  - z\n",
            "l: [x, z]\n",
            "l: [1, x, z]\n",
            "l:\n  - x\n  - &c [1 , y]\n  - *c  # c\n  - z\n",
        ),
    ] {
        yaml_golden_run(target, desired, Some(base), expected);
    }
    yaml_keyed_golden(
        "l:\n  - &a\n    name: a\n    m: 0440\n  - name: b\n    of: *a\n    v: 0644\n",
        "l: [{name: a, m: 5}]\n",
        None,
        "l:\n  - &a\n    name: a\n    m: 5\n  - name: b\n    of:\n      name: a\n      m: 0440\n    v: 0644\n",
    );
    yaml_keyed_golden(
        "b: &b\n  m: 0440\n  v: 1\nl:\n  - name: a\n    of: *b  # c\n    v: 0644\n",
        "l: [{name: a, of: {v: 2}}]\n",
        None,
        "b: &b\n  m: 0440\n  v: 1\nl:\n  - name: a\n    of:  # c\n      m: 0440\n      v: 2\n    v: 0644\n",
    );
}

#[test]
fn a_list_with_a_key_that_is_an_alias_left_without_its_anchor_is_written_again() {
    yaml_golden(
        "a: {&k x: 1}\nl:\n  - a  # c\n  - *k : 0440\n    b: yes\nm:\n  - a  # c\n",
        "l: [w]\nm: [w]\n",
        Some("a: {x: 1}\n"),
        "l:\n  - a\n  - x: 0440\n    b: yes\n  - w\nm:\n  - a  # c\n  - w\n",
    );
}

#[test]
fn anchors_lost_one_after_another_are_all_followed() {
    let mut target = String::from("k: {&k0 k: 1}\n");
    let mut expected = String::new();
    for i in 0..12 {
        target.push_str(&format!(
            "l{i}:\n  - a  # c\n  - {{*k{i} : 0440, &k{} k{i}: 1}}\n",
            i + 1
        ));
        let key = match i {
            0 => "k".to_string(),
            _ => format!("k{}", i - 1),
        };
        expected.push_str(&format!(
            "l{i}:\n  - a\n  - {key}: 0440\n    k{i}: 1\n  - w\n"
        ));
    }
    let desired: String = (0..12).map(|i| format!("l{i}: [w]\n")).collect();
    yaml_golden(&target, &desired, Some("k: {k: 1}\n"), &expected);
}

#[test]
fn a_list_the_file_ends_in_a_block_scalar_of_is_written_again() {
    yaml_golden_settles(
        "a:\n  - x  # c\nl:\n  - 0440  # c\n  - |\n    text",
        "a: [w]\nl: [z]\n",
        None,
        "a:\n  - x  # c\n  - w\nl:\n  - 0440\n  - text\n  - z\n",
    );
}

#[test]
fn a_record_keeps_the_spelling_of_its_other_fields_in_a_list_written_again() {
    yaml_keyed_golden(
        "l:\n  - name: x  # c\n    mode: 0440\n    on: yes\n    in:\n      - {name: y, at: 0644, v: 1}\n  - name: z\n    s: |\n      t",
        "l: [{name: x, in: [{name: y, v: 2}]}, {name: w}]\n",
        None,
        "l:\n  - name: x\n    mode: 0440\n    on: yes\n    in:\n      - name: y\n        at: 0644\n        v: 2\n  - name: z\n    s: t\n  - name: w\n",
    );
    for (flags, target, desired, expected) in [
        (
            vec!["--merge-key", "o.l=id"],
            "o:\n  l:\n    - id: x\n      mode: 0440\n      v: 1\n    - id: z\n      s: |\n        t",
            "o: {l: [{id: x, v: 2}, {id: w}]}\n",
            "o:\n  l:\n    - id: x\n      mode: 0440\n      v: 2\n    - id: z\n      s: t\n    - id: w\n",
        ),
        (
            vec!["--merge-key", "l=id", "--merge-key", "in.m=id"],
            "l:\n  - id: x\n    in:\n      m:\n        - {id: y, mode: 0440, v: 1}\n  - id: z\n    s: |\n      t",
            "l: [{id: x, in: {m: [{id: y, v: 2}]}}, {id: w}]\n",
            "l:\n  - id: x\n    in:\n      m:\n        - id: y\n          mode: 0440\n          v: 2\n  - id: z\n    s: t\n  - id: w\n",
        ),
    ] {
        let fx = Fixture::new("yaml");
        fs::write(fx.target(), target).unwrap();
        fs::write(fx.desired(), desired).unwrap();
        let paths = [fx.target(), fx.desired()].map(|path| path.display().to_string());
        let mut args = vec!["yaml"];
        args.extend(flags);
        args.extend(paths.iter().map(String::as_str));
        let out = run(&args);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(fs::read_to_string(fx.target()).unwrap(), expected);
    }
}

#[test]
fn a_list_that_cannot_be_written_again_does_not_keep_another_from_it() {
    yaml_golden_settles(
        "a:\n  - 200: x\n  - \"200\": y  # c\n  - w\nl:\n  - &a 1\n  - &a 2\n  - [q, *a]\n",
        "a: [{\"200\": x}, {\"200\": y}, v]\nl: [2, 1, [q, 2]]\n",
        Some("a: [{\"200\": x}, {\"200\": y}, w]\nl: [1, 2, [q, 2]]\n"),
        "a:\n  - 200: x\n  - \"200\": y  # c\n  - v\nl:\n  - 2\n  - 1\n  - - q\n    - 2\n",
    );
}

#[test]
fn an_element_that_moves_past_a_reused_anchor_name_leaves_the_aliases_right() {
    yaml_golden(
        "m:\n  - x  # c\nl:\n  - &a 1\n  - x\n  - &a 2\n  - k: *a\n",
        "m: [z]\nl: [x, 2, 1, {k: 2}]\n",
        Some("l: [1, x, 2, {k: 2}]\n"),
        "m:\n  - x  # c\n  - z\nl:\n  - x\n  - 2\n  - 1\n  - k: 2\n",
    );
}

/// saphyr reads `{p: {x: 1}, y: null}` here, so a write would change the app's
/// value.
#[test]
fn a_change_to_a_file_the_parser_misreads_is_refused() {
    let err = yaml_refuses("a: [p: {x: 1, y}]\nb: 1\n", "b: 2\n");
    assert!(err.contains("the parser and the text disagree"), "{err}");
}

#[test]
fn an_explicit_key_with_no_colon_is_set_before_another() {
    yaml_golden_settles("? k0\n? k1\n", "k0: 1\n", None, "? k0\n: 1\n? k1\n");
    yaml_golden_settles(
        "m:\n  ? k0 # c\n  # d\n  ? k1\n",
        "m: {k0: 1}\n",
        None,
        "m:\n  ? k0 # c\n  : 1\n  # d\n  ? k1\n",
    );
}

#[test]
fn the_first_key_of_a_mapping_that_starts_on_an_explicit_keys_value_line_is_pruned() {
    let target = "? a\n: x: 1  # one\n  # about y\n  y: 2\n  z: 3\n";
    yaml_golden_settles(
        target,
        "a: {y: 2, z: 3}\n",
        Some("a: {x: 1, y: 2, z: 3}\n"),
        "? a\n:\n  # about y\n  y: 2\n  z: 3\n",
    );
    yaml_golden_settles(
        "? a\n: x: 1\n  y: 2\n  z: 3\n",
        "a: {z: 3}\n",
        Some("a: {x: 1, y: 2, z: 3}\n"),
        "? a\n: z: 3\n",
    );
    yaml_golden_settles(
        "? a\n: x: 1\n  y: 2\n",
        "a: {w: 3, v: 4}\n",
        Some("a: {x: 1, y: 2}\n"),
        "? a\n: w: 3\n  v: 4\n",
    );
}

#[test]
fn edit_after_a_multibyte_value() {
    yaml_golden(
        "name: \"héllo wörld\"\nport: 1\n",
        "port: 2\n",
        None,
        "name: \"héllo wörld\"\nport: 2\n",
    );
}

#[test]
fn edit_after_a_multibyte_comment() {
    yaml_golden(
        "# café\nport: 1\nother: x\n",
        "port: 2\n",
        None,
        "# café\nport: 2\nother: x\n",
    );
}

#[test]
fn prune_after_a_multibyte_value() {
    yaml_golden("a: €\nb: 1\n", "a: €\n", Some("a: €\nb: 1\n"), "a: €\n");
}

#[test]
fn edit_of_a_multibyte_value() {
    yaml_golden(
        "a: héllo  # ç\nb: 1\n",
        "a: wörld\n",
        None,
        "a: wörld  # ç\nb: 1\n",
    );
}

#[test]
fn addition_after_a_multibyte_last_value() {
    yaml_golden("a: é\n", "b: 1\n", None, "a: é\nb: 1\n");
    yaml_golden("s:\n  a: é\n", "s:\n  b: 1\n", None, "s:\n  a: é\n  b: 1\n");
}

#[test]
fn edit_after_a_byte_order_mark() {
    yaml_golden(
        "\u{feff}a: 1\nb: 2\n",
        "b: 3\n",
        None,
        "\u{feff}a: 1\nb: 3\n",
    );
}

#[test]
fn a_byte_order_mark_is_not_part_of_the_first_key() {
    let written = applies_then_settles(
        "yaml",
        "\u{feff}a: 1\nb: 2\n".as_bytes(),
        b"a: 5\n",
        &[],
        "~ a: 1 => 5\n",
    );
    assert_eq!(String::from_utf8(written).unwrap(), "\u{feff}a: 5\nb: 2\n");
    yaml_prune_golden("\u{feff}a: 1\nb: 2\n", "b: 2\n", "\u{feff}b: 2\n");
}

#[test]
fn a_target_of_only_a_byte_order_mark_is_a_first_apply() {
    for target in ["\u{feff}", "\u{feff}\n", "\u{feff}  \n\n"] {
        let written = applies_then_settles("yaml", target.as_bytes(), b"a: 1\n", &[], "+ a = 1\n");
        assert_eq!(String::from_utf8(written).unwrap(), "\u{feff}a: 1\n");
    }
}

/// The reader takes a second byte-order mark for the start of the first key, and
/// the read-back would strip it as if it were the first.
#[test]
fn a_change_to_a_file_with_two_byte_order_marks_is_refused() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    let text = "\u{feff}\u{feff}a: 1\n";
    fs::write(&target, text).unwrap();
    for desired_text in ["a: 2\n", "a: 1\n"] {
        fs::write(&desired, desired_text).unwrap();
        let err = stderr_of(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
        assert_eq!(
            err,
            "config-graft: cannot safely edit this YAML: it opens with two byte-order marks; \
             aborting rather than risk corrupting the file\n",
            "{desired_text:?}"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
    }
}

/// The editor refuses this file whatever it is asked to change
/// (`a_change_to_a_file_with_two_byte_order_marks_is_refused`), but a DESIRED it
/// already matches asks for nothing.
#[test]
fn a_run_that_changes_nothing_is_not_refused_by_the_editor() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    let text = "\u{feff}\u{feff}a: 1\n";
    fs::write(&target, text).unwrap();
    fs::write(&desired, text).unwrap();
    for flags in [&[][..], &["--check"], &["--diff"], &["--stdout"]] {
        let out = run(&[
            &["yaml"][..],
            flags,
            &[target.to_str().unwrap(), desired.to_str().unwrap()],
        ]
        .concat());
        assert_eq!(out.status.code(), Some(0), "{flags:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{flags:?}: {out:?}");
        let printed: &[u8] = if flags == ["--stdout"] {
            text.as_bytes()
        } else {
            b""
        };
        assert_eq!(out.stdout, printed, "{flags:?}");
        assert_eq!(fs::read_to_string(&target).unwrap(), text, "{flags:?}");
    }
}

#[test]
fn a_byte_order_mark_before_a_comment_is_read() {
    yaml_golden(
        "\u{feff}# c\na: 1\n",
        "b: 2\n",
        None,
        "\u{feff}# c\na: 1\nb: 2\n",
    );
}

#[test]
fn structural_change_after_a_multibyte_comment() {
    yaml_golden(
        "# üü\na: 1\nb: 2\n",
        "a:\n  o: 1\n",
        None,
        "# üü\na:\n  o: 1\nb: 2\n",
    );
}

#[test]
fn edit_after_four_byte_chars() {
    yaml_golden(
        "e: \u{1f600}\u{1f600}\u{1f600}\nf: 1\n",
        "f: 2\n",
        None,
        "e: \u{1f600}\u{1f600}\u{1f600}\nf: 2\n",
    );
}

#[test]
fn edit_of_a_multibyte_value_at_eof_without_newline() {
    yaml_golden("a: 1\nb: é", "b: x\n", None, "a: 1\nb: x");
}

#[test]
fn nested_addition_after_a_multibyte_comment() {
    yaml_golden(
        "# ü\nsec:\n  a: 1\n",
        "sec:\n  b: 2\n",
        None,
        "# ü\nsec:\n  a: 1\n  b: 2\n",
    );
}

/// Apply with BASE equal to TARGET, so every key DESIRED drops is pruned.
fn yaml_prune_golden(target_text: &str, desired_text: &str, expected: &str) {
    yaml_golden(target_text, desired_text, Some(target_text), expected);
}

#[test]
fn prune_of_a_block_collection_keeps_the_next_sibling() {
    yaml_prune_golden("a:\n  x: 1\n  y: 1\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_prune_golden("a:\n  - 1\n  - 2\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_prune_golden("a:\n- 1\n- 2\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_prune_golden(
        "top:\n  a:\n    x: 1\n  b: 2\n",
        "top:\n  b: 2\n",
        "top:\n  b: 2\n",
    );
    yaml_golden(
        "sec:\n  only: 5\na: 1\n",
        "a: 1\n",
        Some("sec:\n  only: 5\n"),
        "a: 1\n",
    );
}

#[test]
fn prune_of_a_block_collection_keeps_the_comment_above_the_next_sibling() {
    yaml_prune_golden(
        "a:\n  x: 1\n# about b\nb: 2\n",
        "b: 2\n",
        "# about b\nb: 2\n",
    );
    yaml_prune_golden(
        "a:\n  - 1\n\n# about b\nb: 2\n",
        "b: 2\n",
        "\n# about b\nb: 2\n",
    );
    yaml_prune_golden(
        "s: |\n  l1\n# about b\nb: 2\n",
        "b: 2\n",
        "# about b\nb: 2\n",
    );
    yaml_prune_golden("a:\n# about b\nb: 2\n", "b: 2\n", "# about b\nb: 2\n");
}

#[test]
fn prune_of_a_collection_ending_in_a_multiline_flow_value() {
    yaml_prune_golden("a: {x: 1,\n  y: 2}\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_golden(
        "a:\n  x: [1,\n    2]\n# about b\nb: 2\n",
        "b: 2\n",
        Some("a:\n  x: [1,\n    2]\nb: 2\n"),
        "# about b\nb: 2\n",
    );
}

#[test]
fn prune_of_a_flow_value_closed_on_a_later_line() {
    yaml_prune_golden("a: {x: 1,\n  y: 2\n  }\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_prune_golden(
        "a:\n  x: [1,\n    2\n    ]\n# about b\nb: 2\n",
        "b: 2\n",
        "# about b\nb: 2\n",
    );
}

#[test]
fn prune_of_a_nested_block_scalar_keeps_the_comment_after_it() {
    yaml_prune_golden(
        "top:\n  s: |\n    l1\n  # about b\n  b: 2\n",
        "top:\n  b: 2\n",
        "top:\n  # about b\n  b: 2\n",
    );
    yaml_prune_golden(
        "top:\n  s: |\n    l1\n\n  b: 2\n",
        "top:\n  b: 2\n",
        "top:\n  b: 2\n",
    );
}

#[test]
fn prune_of_a_block_scalar_takes_its_kept_trailing_lines() {
    yaml_prune_golden("s: |+\n  l1\n\nb: 2\n", "b: 2\n", "b: 2\n");
}

#[test]
fn addition_after_a_block_collection_goes_before_a_trailing_comment() {
    yaml_golden(
        "a:\n  x: 1\n# tail\n",
        "z: 1\n",
        None,
        "a:\n  x: 1\nz: 1\n# tail\n",
    );
}

#[test]
fn nested_block_collection_before_an_indented_sibling() {
    let target = "app: true\na:\n  b:\n    c: 1\n  d:\n    e: 2\n";
    let base = "a:\n  b:\n    c: 1\n  d:\n    e: 2\n";
    yaml_golden(
        target,
        "a:\n  d:\n    e: 2\n",
        Some(base),
        "app: true\na:\n  d:\n    e: 2\n",
    );
    yaml_golden(
        target,
        "a:\n  b: 5\n  d:\n    e: 2\n",
        Some(base),
        "app: true\na:\n  b: 5\n  d:\n    e: 2\n",
    );
}

#[test]
fn prune_of_a_block_collection_and_the_key_after_it() {
    yaml_prune_golden("c: 1\na:\n  x: 1\nb: 1\n", "c: 1\n", "c: 1\n");
    yaml_prune_golden("a:\n  x: 1\nb: 1\n#xyz\nc: 1\n", "c: 1\n", "#xyz\nc: 1\n");
}

#[test]
fn prune_of_an_empty_value_keeps_the_comment_above_the_next_key() {
    yaml_prune_golden("a: !!str\n# about b\nb: 1\n", "b: 1\n", "# about b\nb: 1\n");
    yaml_prune_golden("a: &x\n# about b\nb: 1\n", "b: 1\n", "# about b\nb: 1\n");
    yaml_prune_golden(
        "a:\n  k: x\n  j: !!str\n# about b\nb: 1\n",
        "b: 1\n",
        "# about b\nb: 1\n",
    );
    yaml_prune_golden(
        "a:\n  ? k\n# about b\nb: 1\n",
        "b: 1\n",
        "# about b\nb: 1\n",
    );
    yaml_prune_golden(
        "a:\n  - 1\n  - !!str\n# about b\nb: 1\n",
        "b: 1\n",
        "# about b\nb: 1\n",
    );
    yaml_golden(
        "m:\n  a: &e\n  # about b\n  b: 1\n",
        "m:\n  a:\n    o: 1\n",
        None,
        "m:\n  a:\n    o: 1\n  # about b\n  b: 1\n",
    );
}

#[test]
fn comments_indented_under_a_block_collection_go_with_it() {
    yaml_prune_golden(
        "seqmaps:\n  - name: b\n    v: 2\n    # trailing in item\n# outer\nnext: 1\n",
        "next: 1\n",
        "# outer\nnext: 1\n",
    );
    yaml_golden(
        "deep:\n  l1:\n    l2:\n      l3: |\n        text\n\n    # at l2 level\n",
        "deep:\n  zz: 1\n",
        None,
        "deep:\n  l1:\n    l2:\n      l3: |\n        text\n\n    # at l2 level\n  zz: 1\n",
    );
}

#[test]
fn prune_of_a_multiline_key_takes_all_of_it() {
    yaml_prune_golden(
        "x: 1\n? \"multi\n  # not a comment\"\nb: 1\n",
        "x: 1\nb: 1\n",
        "x: 1\nb: 1\n",
    );
    yaml_prune_golden(
        "a:\n  ? |\n    long\n\n    # content\nb: 1\n",
        "b: 1\n",
        "b: 1\n",
    );
}

#[test]
fn a_block_scalar_in_a_sequence_item_goes_whole() {
    yaml_prune_golden(
        "a:\n  - k: |\n      t\n      # literal\nb: 1\n",
        "b: 1\n",
        "b: 1\n",
    );
    yaml_golden(
        "a:\n  - k: |\n      t\n      # literal\nb: 1\n",
        "a: 5\nb: 1\n",
        None,
        "a: 5\nb: 1\n",
    );
}

#[test]
fn prune_of_a_block_scalar_key_with_a_blank_first_line() {
    for indicator in ["|", ">"] {
        let target = format!("a:\n  q: 1\n  ? {indicator}\n\n    # k\nb: 1\n");
        let kept = "a:\n  q: 1\nb: 1\n";
        yaml_prune_golden(&target, kept, kept);
    }
}

#[test]
fn prune_of_an_empty_value_keeps_a_comment_at_eof() {
    yaml_prune_golden("a: 1\nb: !!str\n# tail", "a: 1\n", "a: 1\n# tail");
    yaml_prune_golden("a: 1\nb:\n  - !!str\n# tail", "a: 1\n", "a: 1\n# tail");
}

#[test]
fn a_comment_indented_deeper_than_an_entry_goes_where_the_entry_does() {
    yaml_prune_golden("a: 1\n  # deeper\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_prune_golden("a: 1\n\t# tab\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_prune_golden(
        "a: 1\n\n  # deeper\n\n# b\nb: 2\n",
        "b: 2\n",
        "\n# b\nb: 2\n",
    );
    yaml_golden(
        "a: 1\n  # deeper\nb: 2\n",
        "a: {o: 1}\n",
        None,
        "a:\n  # deeper\n  o: 1\nb: 2\n",
    );
    yaml_golden(
        "a: 1\nb: 2\n  # deeper\n# top\n",
        "z: 1\n",
        None,
        "a: 1\nb: 2\n  # deeper\nz: 1\n# top\n",
    );
}

#[test]
fn addition_after_an_empty_value_goes_before_a_trailing_comment() {
    yaml_golden(
        "a: !!str\n# tail\n",
        "z: 1\n",
        None,
        "a: !!str\nz: 1\n# tail\n",
    );
}

#[test]
fn a_document_end_marker_survives_a_prune_or_replacement() {
    yaml_golden("x:\n  y: 1\n...\n", "x: S\n", None, "x: S\n...\n");
    yaml_prune_golden("a: 1\ns: |\n  x\n...\n", "a: 1\n", "a: 1\n...\n");
}

#[test]
fn prune_of_an_empty_value_takes_a_tag_on_its_own_line() {
    yaml_prune_golden("c:\n  !!str\nd: 1\ne: 2\n", "d: 1\ne: 2\n", "d: 1\ne: 2\n");
    yaml_prune_golden(
        "a:\n  c:\n    !!str\n  d: 1\nz: 2\n",
        "a:\n  d: 1\nz: 2\n",
        "a:\n  d: 1\nz: 2\n",
    );
    yaml_prune_golden("a:\n  c: 1\n  d:\n    !!str\nz: 2\n", "z: 2\n", "z: 2\n");
    yaml_prune_golden("x: 1\nc:\n  !!str\n", "x: 1\n", "x: 1\n");
    yaml_golden("c:\n  !!str\n", "z: 1\n", None, "c:\n  !!str\nz: 1\n");
    yaml_golden("c:\n  &a\n# t\n", "z: 1\n", None, "c:\n  &a\nz: 1\n# t\n");
}

#[test]
fn prune_of_an_explicit_key_with_a_bare_colon_line() {
    yaml_prune_golden("? k\n:\nb: 1\n", "b: 1\n", "b: 1\n");
}

#[test]
fn an_empty_value_before_a_key_that_starts_with_a_colon() {
    yaml_prune_golden("a: !!str\n:x: 1\n", "\":x\": 1\n", ":x: 1\n");
    yaml_prune_golden("a: !!str\n:,x: 1\n", "\":,x\": 1\n", ":,x: 1\n");
    yaml_prune_golden("a: !!str\n:]: 1\n", "\":]\": 1\n", ":]: 1\n");
    yaml_prune_golden("a: !!str\n:}: 1\n", "\":}\": 1\n", ":}: 1\n");
    yaml_golden(
        "p:\n  a: !!str\n:x: 1\n",
        "p:\n  z: 2\n",
        None,
        "p:\n  a: !!str\n  z: 2\n:x: 1\n",
    );
}

#[test]
fn prune_of_a_last_entry_keeps_a_closing_comment() {
    yaml_prune_golden("a: 1\nb:\n  x: 1\n# tail\n", "a: 1\n", "a: 1\n# tail\n");
    yaml_prune_golden("a: 1\nb: !!str\n# tail\n", "a: 1\n", "a: 1\n# tail\n");
    yaml_golden(
        "a: 1\nb:\n  x: 1\n# tail\n",
        "a: 1\nb: 5\n",
        None,
        "a: 1\nb: 5\n# tail\n",
    );
}

#[test]
fn prune_of_consecutive_block_collections() {
    yaml_golden(
        "k: 1\ns1:\n  x: 1\ns2:\n  y: 2\n",
        "k: 1\n",
        Some("s1:\n  x: 1\ns2:\n  y: 2\n"),
        "k: 1\n",
    );
}

#[test]
fn prune_of_a_block_collection_beside_an_edited_sibling() {
    yaml_prune_golden("a:\n  x: 1\nb: 1\n", "b: €\n", "b: €\n");
    yaml_prune_golden("a:\n  x: é\nb: 1\n", "b: €\n", "b: €\n");
    yaml_golden(
        "# ü\na:\n  x: 1\nb: 1\n",
        "b: €\n",
        Some("a:\n  x: 1\nb: 1\n"),
        "# ü\nb: €\n",
    );
    yaml_golden("a:\n  x: 1\nb: 1\n", "a: 5\nb: €\n", None, "a: 5\nb: €\n");
}

#[test]
fn prune_of_a_block_collection_holding_multibyte_chars() {
    yaml_prune_golden("a:\n  x: é\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_prune_golden("a:\n  - é\nb: 2\n", "b: 2\n", "b: 2\n");
    yaml_golden(
        "# café\na:\n  x: 1\nb: 2\n",
        "b: 2\n",
        Some("a:\n  x: 1\nb: 2\n"),
        "# café\nb: 2\n",
    );
}

#[test]
fn block_collection_replaced_by_a_scalar_keeps_the_next_sibling() {
    yaml_golden("a:\n  x: 1\nb: 2\n", "a: 5\n", None, "a: 5\nb: 2\n");
    yaml_golden(
        "a:\n  x: 1\n# about b\nb: 2\n",
        "a: 5\n",
        None,
        "a: 5\n# about b\nb: 2\n",
    );
}

#[test]
fn addition_after_a_nested_block_collection() {
    yaml_golden(
        "top:\n  a:\n    x: 1\nb: 2\n",
        "top:\n  c: 3\n",
        None,
        "top:\n  a:\n    x: 1\n  c: 3\nb: 2\n",
    );
    yaml_golden(
        "a:\n  x:\n    y: é\nb: 1\n",
        "a:\n  x:\n    y: é\n  zz: 2\nb: 1\n",
        None,
        "a:\n  x:\n    y: é\n  zz: 2\nb: 1\n",
    );
}

#[test]
fn prune_of_two_keys_on_one_flow_line() {
    let target = "{\"a\":1,\"b\":2,\"c\":3}\n";
    yaml_golden_settles(target, "{\"c\":3}\n", Some(target), "{\"c\":3}\n");
    yaml_golden_settles(target, "{\"b\":2}\n", Some(target), "{\"b\":2}\n");
    yaml_golden_settles(target, "{\"a\":1}\n", Some(target), "{\"a\":1}\n");
}

#[test]
fn prune_from_a_one_line_flow_mapping_takes_one_separator() {
    let target = "x: {a: 1, &k b: 2, c: [3], ? d : 4}  # keep\ny: 1\n";
    let base = "x: {a: 1, b: 2, c: [3], d: 4}\n";
    yaml_golden_settles(
        target,
        "x: {b: 2, c: [3], d: 4}\n",
        Some(base),
        "x: {&k b: 2, c: [3], ? d : 4}  # keep\ny: 1\n",
    );
    yaml_golden_settles(
        target,
        "x: {a: 1, c: [3], d: 4}\n",
        Some(base),
        "x: {a: 1, c: [3], ? d : 4}  # keep\ny: 1\n",
    );
    yaml_golden_settles(
        target,
        "x: {a: 1, b: 2}\n",
        Some(base),
        "x: {a: 1, &k b: 2}  # keep\ny: 1\n",
    );
    yaml_golden_settles(
        target,
        "x: {b: 2, d: 4}\n",
        Some(base),
        "x: {&k b: 2, ? d : 4}  # keep\ny: 1\n",
    );
    yaml_golden_settles(
        "{a: 1, b: 2, }\n",
        "a: 1\n",
        Some("a: 1\nb: 2\n"),
        "{a: 1, }\n",
    );
    yaml_golden_settles("{a, b: 2}\n", "b: 2\n", Some("a: null\nb: 2\n"), "{b: 2}\n");
}

#[test]
fn prune_from_a_multi_line_flow_mapping_takes_whole_lines() {
    let target = "{\n  a: 1,  # one\n  b: 2,  # two\n  c: 3, d: 4\n}\n";
    let base = "a: 1\nb: 2\nc: 3\nd: 4\n";
    yaml_golden_settles(
        target,
        "a: 1\nc: 3\nd: 4\n",
        Some(base),
        "{\n  a: 1,  # one\n  c: 3, d: 4\n}\n",
    );
    yaml_golden_settles(
        target,
        "a: 1\nb: 2\nd: 4\n",
        Some(base),
        "{\n  a: 1,  # one\n  b: 2,  # two\n  d: 4\n}\n",
    );
    yaml_golden_settles(
        target,
        "a: 1\nb: 2\nc: 3\n",
        Some(base),
        "{\n  a: 1,  # one\n  b: 2,  # two\n  c: 3\n}\n",
    );
    yaml_golden_settles(
        "x: {a: 1,\n  b: 2}\n",
        "x: {b: 2}\n",
        Some("x: {a: 1, b: 2}\n"),
        "x: {\n  b: 2}\n",
    );
    yaml_golden_settles(
        "x: {a: 1,  # one\n  b: 2}\n",
        "x: {b: 2}\n",
        Some("x: {a: 1, b: 2}\n"),
        "x: {\n  b: 2}\n",
    );
    yaml_golden_settles(
        "{\r\n  a: 1,\r\n  b: 2\r\n}\r\n",
        "a: 1\n",
        Some("a: 1\nb: 2\n"),
        "{\r\n  a: 1\r\n}\r\n",
    );
    yaml_golden_settles(
        "{\n  \"a\": 1,  # really ?\n  \"b\": 2\n}\n",
        "a: 1\n",
        Some("a: 1\nb: 2\n"),
        "{\n  \"a\": 1  # really ?\n}\n",
    );
    yaml_golden_settles(
        "{ a: 1, # about a\n  b: 2 }\n",
        "b: 2\n",
        Some("a: 1\nb: 2\n"),
        "{\n  b: 2 }\n",
    );
}

#[test]
fn a_comment_ending_in_an_anchor_tag_or_question_mark_stays_a_comment() {
    for comment in ["see &x", "keep !!str", "why ?"] {
        yaml_golden_settles(
            &format!("{{a: 1, # {comment}\n b: 2}}\n"),
            "b: 2\n",
            Some("a: 1\nb: 2\n"),
            "{\n b: 2}\n",
        );
    }
}

#[test]
fn an_anchor_holding_a_hash_on_the_line_before_its_key_goes_with_its_entry() {
    yaml_golden_settles(
        "{x: 1,\n &a#b\n b: 2, c: 3}\n",
        "x: 1\nc: 3\n",
        Some("x: 1\nb: 2\nc: 3\n"),
        "{x: 1,\n c: 3}\n",
    );
}

#[test]
fn a_comma_left_alone_on_its_line_goes_with_the_line() {
    yaml_golden_settles(
        "{\n  a: 1\n  ,\n  b: 2\n}\n",
        "a: 1\n",
        Some("a: 1\nb: 2\n"),
        "{\n  a: 1\n}\n",
    );
}

#[test]
fn a_flow_mapping_ending_in_a_nested_one_with_a_trailing_comma_is_edited_after_it() {
    yaml_golden_settles(
        "{a: 1, b: {x: 1,}}\n",
        "a: 1\nb: {x: 1}\nc: 3\n",
        None,
        "{a: 1, b: {x: 1,}, c: 3}\n",
    );
    yaml_golden_settles(
        "{a: {x: 1,}, b: 2}\n",
        "a: {x: 1}\n",
        Some("a: {x: 1}\nb: 2\n"),
        "{a: {x: 1,}}\n",
    );
}

#[test]
fn a_key_added_after_an_alias_to_an_empty_collection_in_a_flow_mapping() {
    yaml_golden_settles(
        "{e: &s [], a: *s}\n",
        "e: []\na: []\nb: 2\n",
        None,
        "{e: &s [], a: *s, b: 2}\n",
    );
    yaml_golden_settles(
        "e: &s []\nx: {k: 1, a: *s}\n",
        "e: []\nx: {a: [], b: 2}\n",
        Some("e: []\nx: {k: 1, a: []}\n"),
        "e: &s []\nx: {a: *s, b: 2}\n",
    );
}

#[test]
fn prune_of_every_key_of_a_flow_mapping_leaves_its_brackets() {
    yaml_golden_settles(
        "{a: 1, b: 2, }  # keep\n",
        "{}\n",
        Some("a: 1\nb: 2\n"),
        "{}  # keep\n",
    );
}

#[test]
fn a_comment_in_a_flow_collection_goes_or_stays_with_what_it_follows() {
    for (target, desired, base, expected) in [
        (
            "x: {a: 1,  # one\n  b: 2}\n",
            "x: {a: 1}\n",
            "x: {a: 1, b: 2}\n",
            "x: {a: 1  # one\n  }\n",
        ),
        (
            "x: {a: 1  # one\n  , b: 2}\n",
            "x: {b: 2}\n",
            "x: {a: 1, b: 2}\n",
            "x: {\n  b: 2}\n",
        ),
        (
            "l: [a, # about a\n     b, # about b\n     c]\n",
            "l: [a, b]\n",
            "l: [a, b, c]\n",
            "l: [a, # about a\n     b # about b\n     ]\n",
        ),
        (
            "l: [ a,\n      b, c # why c\n    ]\n",
            "l: [a, b]\n",
            "l: [a, b, c]\n",
            "l: [ a,\n      b\n    ]\n",
        ),
        (
            "l: [a, b, # about b\n     c, d]\n",
            "l: [a, c, d]\n",
            "l: [a, b, c, d]\n",
            "l: [a,\n     c, d]\n",
        ),
        (
            "l: [\n  a,\n  # about b\n  b,\n  # about c\n  c, # c\n  d\n]\n",
            "l: [a, d]\n",
            "l: [a, b, c, d]\n",
            "l: [\n  a,\n  # about b\n  # about c\n  d\n]\n",
        ),
        (
            "l: [\n  a # a\n  , b # b\n  # own\n  , c # c\n]\n",
            "l: [b, c, n, a]\n",
            "l: [a, b, c]\n",
            "l: [\n  b # b\n  # own\n  , c, # c\n  x,\n  a # a\n]\n",
        ),
        (
            "l: [\n  a\n  , b # b\n]\nm:\n  - x # x\n",
            "l: [b]\nm: [z]\n",
            "l: [a, b]\n",
            "l: [\n  b # b\n]\nm:\n  - x # x\n  - z\n",
        ),
        (
            "l: [a, # about a\n     b, # about b\n     c, # about c\n    ]\n",
            "l: [c, a, b]\n",
            "l: [a, b, c]\n",
            "l: [c, # about c\n     a, # about a\n     b, # about b\n    ]\n",
        ),
        (
            "l: [\n  a, # about a\n  b ]\n",
            "l: [b, a]\n",
            "l: [a, b]\n",
            "l: [\n  b,\n  a # about a\n  ]\n",
        ),
        (
            "l: [ # all\n  a,\n  b\n]\n",
            "l: [n, b]\n",
            "l: [a, b]\n",
            "l: [ # all\n  x,\n  b\n]\n",
        ),
        (
            "l: [a, b, c, # c\n  d]\n",
            "l: [c, a, b, d]\n",
            "l: [a, b, c, d]\n",
            "l: [c, # c\n  a, b,\n  d]\n",
        ),
    ] {
        yaml_golden_settles(target, &desired.replace("n,", "x,"), Some(base), expected);
    }
}

#[test]
fn a_prune_of_the_first_entry_takes_its_anchor() {
    yaml_golden_settles(
        "{&k a: 1, b: 2}\n",
        "b: 2\n",
        Some("a: 1\nb: 2\n"),
        "{b: 2}\n",
    );
}

#[test]
fn a_comment_at_the_start_of_a_line_is_not_an_anchor() {
    yaml_golden_settles(
        "{a: 1,\n# see &x\n b: 2}\n",
        "b: 2\n",
        Some("a: 1\nb: 2\n"),
        "{\n# see &x\n b: 2}\n",
    );
    yaml_golden_settles(
        "{a: 1,\n# see &x\n b: 2, c: 3}\n",
        "a: 1\nc: 3\n",
        Some("a: 1\nb: 2\nc: 3\n"),
        "{a: 1,\n# see &x\n c: 3}\n",
    );
}

#[test]
fn a_key_added_after_a_spaced_trailing_comma_keeps_it() {
    yaml_golden_settles(
        "x: {\n  a: 1 ,\n}\n",
        "x: {a: 1, b: 2}\n",
        None,
        "x: {\n  a: 1 ,\n  b: 2,\n}\n",
    );
}

#[test]
fn a_key_renamed_in_a_flow_mapping_stays_inside_it() {
    yaml_golden_settles(
        "x: {a: 1}  # keep\n",
        "x: {b: 1}\n",
        Some("x: {a: 1}\n"),
        "x: {b: 1}  # keep\n",
    );
    yaml_golden_settles(
        "{\"a\":1,\"b\":2}\n",
        "{\"a\":1,\"c\":2}\n",
        Some("{\"a\":1,\"b\":2}\n"),
        "{\"a\":1,\"c\":2}\n",
    );
    yaml_golden_settles(
        "{\n  a: 1,\n  b: 2\n}\n",
        "a: 1\nc: 3\n",
        Some("a: 1\nb: 2\n"),
        "{\n  a: 1,\n  c: 3\n}\n",
    );
}

#[test]
fn a_key_added_to_a_multi_line_flow_mapping_gets_a_line_of_its_own() {
    yaml_golden_settles(
        "x: {\n  a: 1  # keep\n}\n",
        "x: {b: {c: [1]}}\n",
        None,
        "x: {\n  a: 1,  # keep\n  b: {c: [1]}\n}\n",
    );
    yaml_golden_settles(
        "x: {\n  \ta: 1,\n}\n",
        "x: {b: 2, c: 3}\n",
        None,
        "x: {\n  \ta: 1,\n  \tb: 2,\n  \tc: 3,\n}\n",
    );
}

#[test]
fn adjacent_prune_and_addition_both_apply() {
    yaml_golden(
        "a: 1\nb: 2\n",
        "a: 1\nc: 3\n",
        Some("a: 1\nb: 2\n"),
        "a: 1\nc: 3\n",
    );
}

#[test]
fn stdout_does_not_modify_yaml_target() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "a: 1  # c\n").unwrap();
    fs::write(&desired, "a: 2\n").unwrap();

    let out = run(&[
        "yaml",
        "--stdout",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert_eq!(fs::read_to_string(&target).unwrap(), "a: 1  # c\n"); // untouched
    assert_eq!(String::from_utf8_lossy(&out.stdout), "a: 2  # c\n");
}

// ----- YAML safety / refusal (never corrupt) -----

/// Assert applying `desired` onto `target` exits 1 and leaves the file
/// unchanged, returning the run's stderr.
fn yaml_refuses(target_text: &str, desired_text: &str) -> String {
    yaml_refuses_with_base(target_text, desired_text, None)
}

/// [`yaml_refuses`] with an optional BASE.
fn yaml_refuses_with_base(
    target_text: &str,
    desired_text: &str,
    base_text: Option<&str>,
) -> String {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, target_text).unwrap();
    fs::write(&desired, desired_text).unwrap();
    let mut args = vec![
        "yaml".to_string(),
        target.to_str().unwrap().to_string(),
        desired.to_str().unwrap().to_string(),
    ];
    if let Some(b) = base_text {
        let base = fx.base();
        fs::write(&base, b).unwrap();
        args.push(base.to_str().unwrap().to_string());
    }
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = run(&argv);
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected refusal (exit 1): {out:?}"
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        target_text,
        "target must be left byte-unchanged on refusal"
    );
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn refuses_custom_tag_target() {
    yaml_refuses("a: !mytag 1\nb: 2\n", "b: 3\n");
}

#[test]
fn refuses_multi_document_target() {
    yaml_refuses("---\na: 1\n---\nb: 2\n", "a: 9\n");
}

#[test]
fn refuses_null_key_target() {
    yaml_refuses("~: a\nb: 2\n", "b: 3\n");
}

#[test]
fn a_desired_string_key_manages_a_targets_integer_key() {
    yaml_golden_settles(
        "paths:\n  /x:\n    responses:\n      200:  # ok\n        description: OK\n      404:\n        description: no\n",
        "paths:\n  /x:\n    responses:\n      \"200\":\n        description: Fine\n      \"500\":\n        description: err\n",
        None,
        "paths:\n  /x:\n    responses:\n      200:  # ok\n        description: Fine\n      404:\n        description: no\n      500:\n        description: err\n",
    );
}

#[test]
fn a_key_that_is_not_a_string_keeps_its_spelling() {
    yaml_golden_settles(
        "a: 1\n0x10: x  # c\ntrue: w\n1.50: z\n",
        "\"16\": [1, 2]\n\"true\": v\n\"1.5\": {p: 1}\n",
        None,
        "a: 1\n0x10:  # c\n  - 1\n  - 2\ntrue: v\n1.50:\n  p: 1\n",
    );
    yaml_golden_settles(
        "m:\n  n:\n    x: a !b\n    200: c\n",
        "m:\n  n:\n    x: a !b\n    \"200\": [1]\n",
        None,
        "m:\n  n:\n    x: a !b\n    200:\n      - 1\n",
    );
    yaml_golden_settles(
        "{200: a, 300: b}  # keep\n",
        "\"300\": c\n",
        Some("\"200\": a\n\"300\": b\n"),
        "{300: c}  # keep\n",
    );
}

#[test]
fn a_rewritten_value_keeps_the_types_of_the_keys_in_it() {
    yaml_golden_settles(
        "x:\n  - 200: a\n    0x12C: b\n  - c\n",
        "x: [d]\n",
        None,
        "x:\n  - 200: a\n    0x12C: b\n  - c\n  - d\n",
    );
    yaml_golden_settles(
        "x: [{200: a}]  # c\n",
        "x: [d, {\"300\": e}]\n",
        None,
        "x: [{200: a}, d, {300: e}]  # c\n",
    );
    yaml_golden_settles(
        "x: {200: {true: a}}  # c\n",
        "x: {\"200\": {\"true\": [b], \"false\": c}}\n",
        None,
        "x: {200: {true: [b], false: c}}  # c\n",
    );
    yaml_golden_settles(
        "x:\n  - \"200\": a\n  - c\n",
        "x: [d]\n",
        None,
        "x:\n  - \"200\": a\n  - c\n  - d\n",
    );
    yaml_golden_settles(
        "x:\n  - !!str 200: a\n",
        "x: [d]\n",
        None,
        "x:\n  - !!str 200: a\n  - d\n",
    );
    yaml_golden_settles(
        "{\"x\":[{200: \"a\"}],\"y\":1}\n",
        "x: [\"d\"]\n",
        None,
        "{\"x\":[{200: \"a\"},\"d\"],\"y\":1}\n",
    );
}

#[test]
fn a_merged_record_keeps_its_keys_types_and_a_new_one_takes_its_fellows_kind() {
    let written = applies_then_settles(
        "yaml",
        b"rules:\n  - name: a\n    codes:\n      200: ok\n      404: missing\n  - name: b\n    codes:\n      200: fine\n",
        b"rules:\n  - name: a\n    codes:\n      \"404\": gone\n      \"500\": err\n  - name: c\n    codes:\n      \"301\": moved\n",
        &["--merge-key", "name"],
        "~ rules: [{\"name\":\"a\",\"codes\":{\"200\":\"ok\",\"404\":\"missing\"}},{\"name\":\"b\",\"codes\":{\"200\":\"fine\"}}] => [{\"name\":\"a\",\"codes\":{\"200\":\"ok\",\"404\":\"gone\",\"500\":\"err\"}},{\"name\":\"b\",\"codes\":{\"200\":\"fine\"}},{\"name\":\"c\",\"codes\":{\"301\":\"moved\"}}]\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "rules:\n  - name: a\n    codes:\n      200: ok\n      404: gone\n      500: err\n  - name: b\n    codes:\n      200: fine\n  - name: c\n    codes:\n      301: moved\n"
    );
}

#[test]
fn an_element_with_a_key_the_target_writes_as_two_types_is_refused() {
    for (target, added) in [
        (
            "x:\n  - 200: a\n  - \"200\": b\n",
            "x:\n  - 200: a\n  - \"200\": b\n  - d\n",
        ),
        (
            "x:\n  - !!int \"200\": a\n",
            "x:\n  - !!int \"200\": a\n  - d\n",
        ),
        (
            "x:\n  - ? !!float\n      200\n    : a\n",
            "x:\n  - ? !!float\n      200\n    : a\n  - d\n",
        ),
        (
            "b: {&a !!int \"200\": p}\nx:\n  - *a : q\n",
            "b: {&a !!int \"200\": p}\nx:\n  - *a : q\n  - d\n",
        ),
        (
            "b: {&a 200: p}\nx: [{*a : q}]\n",
            "b: {&a 200: p}\nx: [{*a : q}, d]\n",
        ),
    ] {
        yaml_golden_settles(target, "x: [d]\n", None, added);
        let err = yaml_refuses(target, "x: [{\"200\": z, \"200.0\": z}]\n");
        assert!(
            err.contains(
                " at `x`: the value holds a key the target writes as two types, behind a tag or \
                 as an alias, which rewriting the value cannot keep"
            ),
            "{target:?}: {err}"
        );
    }
}

#[test]
fn a_key_written_as_an_alias_in_a_list_stays_one() {
    yaml_golden_settles(
        "b: {&a k: p}\nx: [{*a : q}]\n",
        "x: [z]\n",
        None,
        "b: {&a k: p}\nx: [{*a : q}, z]\n",
    );
}

#[test]
fn a_value_holding_such_a_key_is_replaced_when_the_key_goes() {
    yaml_golden_settles("x: [{200: a}]  # c\n", "x: 5\n", None, "x: 5  # c\n");
    yaml_golden_settles(
        "x: {200: a}  # c\n",
        "x: [{\"200\": a}]\n",
        None,
        "x: [{\"200\": a}]  # c\n",
    );
}

#[test]
fn a_string_key_a_lone_line_would_read_otherwise_is_re_rendered_as_before() {
    yaml_golden_settles(
        "m:\n  ---: a\n  b: 1\n",
        "m: {\"---\": [1]}\n",
        None,
        "m:\n  \"---\":\n    - 1\n  b: 1\n",
    );
}

#[test]
fn a_key_config_graft_adds_takes_the_kind_its_siblings_share() {
    for (target, desired, expected) in [
        (
            "m:\n  200: a\n  404: b\n",
            "m: {\"500\": c, \"-5\": d}\n",
            "m:\n  200: a\n  404: b\n  500: c\n  -5: d\n",
        ),
        (
            "m: {200: a}\n",
            "m: {\"500\": c}\n",
            "m: {200: a, 500: c}\n",
        ),
        (
            "m:\n  true: a\n",
            "m: {\"false\": c}\n",
            "m:\n  true: a\n  false: c\n",
        ),
        (
            "m:\n  1.5: a\n",
            "m: {\"2.5\": c, \"1e+300\": d}\n",
            "m:\n  1.5: a\n  2.5: c\n  \"1e+300\": d\n",
        ),
        (
            "m:\n  0.0: a\n  1.5: b\n",
            "m: {\"-0.0\": c, \"-1.5\": d}\n",
            "m:\n  0.0: a\n  1.5: b\n  \"-0.0\": c\n  -1.5: d\n",
        ),
    ] {
        yaml_golden_settles(target, desired, None, expected);
    }
}

#[test]
fn a_key_config_graft_adds_is_written_as_a_string_unless_its_siblings_settle_it() {
    for (target, desired, expected) in [
        (
            "a: 1\n",
            "200: x\ntrue: w\n",
            "a: 1\n\"200\": x\n\"true\": w\n",
        ),
        (
            "m:\n  200: a\n  b: 1\n",
            "m: {\"500\": c}\n",
            "m:\n  200: a\n  b: 1\n  \"500\": c\n",
        ),
        (
            "m:\n  200: a\n  1.5: b\n",
            "m: {\"300\": c}\n",
            "m:\n  200: a\n  1.5: b\n  \"300\": c\n",
        ),
        (
            "m:\n  200: a\n",
            "m: {\"007\": c, \"0x10\": d, \"+5\": e, \"1.5\": f, \"true\": g}\n",
            "m:\n  200: a\n  \"007\": c\n  \"0x10\": d\n  \"+5\": e\n  \"1.5\": f\n  \"true\": g\n",
        ),
        (
            "m:\n  \"200\": a\n",
            "m: {\"500\": c}\n",
            "m:\n  \"200\": a\n  \"500\": c\n",
        ),
        (
            "m:\n  !!str 200: a\n  404: b\n",
            "m: {\"500\": c}\n",
            "m:\n  !!str 200: a\n  404: b\n  \"500\": c\n",
        ),
        ("m: {}\n", "m: {\"300\": c}\n", "m:\n  \"300\": c\n"),
    ] {
        yaml_golden_settles(target, desired, None, expected);
    }
}

#[test]
fn a_re_render_that_would_drop_a_keys_tag_is_refused() {
    for (target, desired, at) in [
        ("a: 1\n!!int \"200\": x\n", "\"200\": [1]\n", "200"),
        (
            "x: 1\n? !!float\n  200\n: a\n",
            "\"200.0\": [1]\n",
            "\"200.0\"",
        ),
        ("x: 1\n? !!int\n  \"200\"\n: a\n", "\"200\": [1]\n", "200"),
        (
            "b: {&a !!int \"200\": p}\nx:\n  *a : q\n",
            "x: {\"200\": [1]}\n",
            "x.200",
        ),
    ] {
        let err = yaml_refuses(target, desired);
        assert!(
            err.contains(&format!(
                " at `{at}`: the key has a tag, which re-rendering the entry would drop"
            )),
            "{target:?}: {err}"
        );
    }
    yaml_golden_settles(
        "a: 1\n!!str 200: x\n",
        "\"200\": [1]\n",
        None,
        "a: 1\n\"200\":\n  - 1\n",
    );
}

#[test]
fn refuses_when_an_edit_would_desync_an_alias() {
    // Changing an anchored value would change the aliased copy too; the
    // round-trip backstop catches the mismatch and refuses.
    for (target, desired, at) in [
        ("base: &b\n  x: 1\nuse: *b\n", "base:\n  x: 2\n", "use.x"),
        ("a: &x 1\nb: *x\n", "a: 5\n", "b"),
    ] {
        let err = yaml_refuses(target, desired);
        assert_eq!(
            err,
            format!(
                "config-graft: cannot safely edit this YAML at `{at}`: the edited text \
                 does not read back as the result, as when an edit changes a node an alias \
                 still refers to; aborting rather than risk corrupting the file\n"
            ),
            "{target:?}"
        );
    }
}

const DANGLING_ALIAS: &str = "cannot safely edit this YAML: an alias would be left without its \
    anchor, as when an edit removes or re-renders an anchored node the alias still refers to;";

#[test]
fn refuses_to_prune_an_anchored_node_an_alias_still_uses() {
    for (target, desired) in [
        ("a: &x 1\nb: *x\n", "b: 1\n"),
        ("a: &x\n  p: 1\nb: *x\n", "b:\n  p: 1\n"),
    ] {
        let err = yaml_refuses_with_base(target, desired, Some(target));
        assert!(err.contains(DANGLING_ALIAS), "{target:?}: {err}");
    }
}

#[test]
fn an_alias_to_a_scalar_is_replaced_like_any_value() {
    yaml_golden("a: &x 1\nb: *x\n", "b: 2\n", None, "a: &x 1\nb: 2\n");
}

#[test]
fn an_alias_to_a_scalar_is_pruned_like_any_value() {
    yaml_prune_golden("a: &x 1\nb: *x\nc: 3\n", "a: 1\nc: 3\n", "a: &x 1\nc: 3\n");
    yaml_golden(
        "a: &x 1\nb: *x\nc: 3\n",
        "a: 1\n",
        Some("b: 1\nc: 3\n"),
        "a: &x 1\n",
    );
}

#[test]
fn an_anchored_node_no_alias_refers_to_is_edited_in_place() {
    yaml_golden("a: &x 1\nb: 2\n", "a: 5\n", None, "a: &x 5\nb: 2\n");
    yaml_golden(
        "a: &x\n  p: 1\nb: 2\n",
        "a:\n  p: 5\n",
        None,
        "a: &x\n  p: 5\nb: 2\n",
    );
}

#[test]
fn an_anchored_node_is_edited_once_its_last_alias_is_pruned() {
    yaml_golden(
        "a: &x 1\nb: *x\n",
        "a: 5\n",
        Some("a: 1\nb: 1\n"),
        "a: &x 5\n",
    );
}

#[test]
fn a_changed_list_keeps_its_anchors_and_aliases() {
    yaml_golden(
        "s:\n  - &x 1\n  - 2\nc: 1\n",
        "s: [1, 2, 3]\n",
        None,
        "s:\n  - &x 1\n  - 2\n  - 3\nc: 1\n",
    );
    yaml_golden(
        "a: &x 1\nc: 1\n",
        "a:\n  p: 1\n",
        None,
        "a:\n  p: 1\nc: 1\n",
    );
    yaml_golden(
        "a: &x 1\ns:\n  - *x\n  - 2\n",
        "a: 1\ns: [1, 2, 3]\n",
        None,
        "a: &x 1\ns:\n  - *x\n  - 2\n  - 3\n",
    );
}

#[test]
fn desired_anchors_and_aliases_are_written_expanded() {
    yaml_golden(
        "c: 1\n",
        "c: 1\nd: &y {p: 1}\ne: *y\n",
        None,
        "c: 1\nd:\n  p: 1\ne:\n  p: 1\n",
    );
}

#[test]
fn anchors_and_aliases_are_kept_when_an_unrelated_key_changes() {
    let target = "a: &x 1\nb: *x\nc: 1\n";
    yaml_golden(target, "c: 2\n", None, "a: &x 1\nb: *x\nc: 2\n");
    yaml_golden(target, "a: 1\nb: 1\nc: 2\n", None, "a: &x 1\nb: *x\nc: 2\n");
}

#[test]
fn a_declared_empty_mapping_before_a_sibling_is_kept() {
    yaml_golden(
        "sec:\n  only: 5\napp: true  # keep\n",
        "sec: {}\n",
        Some("sec:\n  only: 5\n"),
        "sec: {}\napp: true  # keep\n",
    );
}

#[test]
fn a_declared_empty_mapping_under_an_explicit_key_is_kept() {
    let base = Some("sec:\n  only: 5\n");
    yaml_golden(
        "? sec\n: only: 5\napp: true\n",
        "sec: {}\n",
        base,
        "sec: {}\napp: true\n",
    );
    yaml_golden("? sec\n:\n  only: 5\n", "sec: {}\n", base, "sec: {}\n");
    yaml_golden(
        "p:\n  ? sec\n  : only: 5\n  z: 1\n",
        "p:\n  sec: {}\n",
        Some("p:\n  sec:\n    only: 5\n"),
        "p:\n  sec: {}\n  z: 1\n",
    );
}

#[test]
fn a_nested_declared_empty_mapping_beside_a_pruned_sibling_is_kept() {
    let base = "a:\n  b:\n    c: 1\n  d:\n    e: 2\n";
    yaml_golden(
        "app: true\na:\n  b:\n    c: 1\n  d:\n    e: 2\n",
        "a:\n  b: {}\n",
        Some(base),
        "app: true\na:\n  b: {}\n",
    );
    yaml_golden(
        "a:\n  b:\n    c: 1\n  d:\n    e: 2\napp: true\n",
        "a:\n  b: {}\n",
        Some(base),
        "a:\n  b: {}\napp: true\n",
    );
}

#[test]
fn invalid_desired_yaml_exits_one() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "a: 1\n").unwrap();
    fs::write(&desired, "~: a\n").unwrap(); // null key
    let out = run(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(fs::read_to_string(&target).unwrap(), "a: 1\n");
}

// ----- YAML file-handling parity -----

#[test]
fn canonical_first_apply_then_preserves_user_comments() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "a: 1\n").unwrap();

    // First apply: target absent, so canonical output.
    assert!(
        run(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    // User edits the file, adding a comment.
    let edited = format!("{}b: 2  # mine\n", fs::read_to_string(&target).unwrap());
    fs::write(&target, &edited).unwrap();

    // Re-apply with a changed value: the user's comment survives.
    fs::write(&desired, "a: 9\n").unwrap();
    assert!(
        run(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "a: 9\nb: 2  # mine\n");
}

#[test]
fn comment_only_target_keeps_its_comments() {
    yaml_golden("# header\n", "a: 1\n", None, "# header\na: 1\n");
    yaml_golden("# header", "a: 1\n", None, "# header\na: 1\n");
    yaml_golden("# café\n", "a: 1\n", None, "# café\na: 1\n");
    yaml_golden(
        "# header\n\n# more\n",
        "sec:\n  a: 1\nb: 2\n",
        None,
        "# header\n\n# more\nsec:\n  a: 1\nb: 2\n",
    );
}

#[test]
fn bare_document_marker_target_is_an_empty_mapping() {
    yaml_golden("---\n", "a: 1\n", None, "---\na: 1\n");
    yaml_golden(
        "# a\n--- # b\n# c\n",
        "a: 1\n",
        None,
        "# a\n--- # b\n# c\na: 1\n",
    );
}

#[test]
fn comment_only_target_is_unchanged_by_an_empty_desired() {
    yaml_golden("# header\n", "{}\n", None, "# header\n");
}

#[test]
fn null_root_target_is_still_not_a_mapping() {
    for text in ["null\n", "--- ~\n", "---\n...\n"] {
        let err = yaml_refuses(text, "a: 1\n");
        assert!(err.contains("its root is not a mapping"), "{text:?}: {err}");
    }
}

#[test]
fn comment_only_target_reapply_is_a_no_op() {
    for text in ["# header\n", "---\n"] {
        let fx = Fixture::new("yaml");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&target, text).unwrap();
        fs::write(&desired, "a: 1\n").unwrap();
        let args = [target.to_str().unwrap(), desired.to_str().unwrap()];
        assert!(run(&["yaml", args[0], args[1]]).status.success());
        let check = run(&["yaml", "--check", args[0], args[1]]);
        assert_eq!(check.status.code(), Some(0), "{text:?}: {check:?}");
    }
}

#[test]
fn comment_only_desired_prunes_managed_keys() {
    yaml_golden(
        "a: 1\napp: 2\n",
        "# nothing managed\n",
        Some("a: 1\n"),
        "app: 2\n",
    );
}

#[test]
fn prune_of_every_key_keeps_the_comments_above_an_empty_mapping() {
    yaml_golden("# café\na: 1\n", "# x\n", Some("a: 1\n"), "# café\n{}\n");
    for desired in ["{}\n", "---\n", "# nothing managed\n"] {
        yaml_golden("# h\na: 1\n", desired, Some("a: 1\n"), "# h\n{}\n");
        yaml_golden("a: 1\n# tail\n", desired, Some("a: 1\n"), "# tail\n{}\n");
        yaml_golden("a: 1\n# tail", desired, Some("a: 1\n"), "# tail\n{}\n");
        yaml_golden("---\na: 1\n", desired, Some("a: 1\n"), "---\n{}\n");
    }
}

#[test]
fn prune_of_every_key_writes_an_empty_mapping() {
    for desired in ["{}\n", "---\n", "# nothing managed\n"] {
        yaml_golden("a: 1\n", desired, Some("a: 1\n"), "{}\n");
        yaml_golden("t:\n  a: 1\n", desired, Some("t:\n  a: 1\n"), "{}\n");
        yaml_golden("a: 1\r\nb: 2\r\n", desired, Some("a: 1\nb: 2\n"), "{}\r\n");
    }
    yaml_golden("{}\n", "{}\n", Some("a: 1\n"), "{}\n");
    yaml_golden("{\n  a: 1\n}\n", "{}\n", Some("a: 1\n"), "{\n}\n");
    yaml_golden("\n\na: 1\n\t\n", "{}\n", Some("a: 1\n"), "{}\n");
    yaml_golden("a: &x 1\nb: *x\n", "{}\n", Some("a: 1\nb: 1\n"), "{}\n");
}

#[test]
fn prune_of_every_key_writes_the_empty_mapping_before_a_document_end() {
    let base = Some("a: 1\n");
    yaml_golden("a: 1\n...\n", "{}\n", base, "{}\n...\n");
    yaml_golden("---\na: 1\n...\n", "{}\n", base, "---\n{}\n...\n");
    yaml_golden("a: 1\n...\n# after\n", "{}\n", base, "{}\n...\n# after\n");
    yaml_golden("a: 1\n...\t# c\n", "{}\n", base, "{}\n...\t# c\n");
}

#[test]
fn an_empty_desired_prunes_managed_keys_and_keeps_the_apps_keys_and_comments() {
    // The Nix modules prune a removed `managedYaml` entry against the empty
    // DESIRED `{}`: keys still equal to BASE go, and the app's keys, comments
    // and edits stay. A file holding only managed keys is
    // `prune_of_every_key_writes_an_empty_mapping`.
    yaml_golden(
        "# app\nmanaged: 1\nedited: 9\nt:\n  x: 1\n  app: 2\napp: true\n",
        "{}\n",
        Some("managed: 1\nedited: 5\nt:\n  x: 1\n"),
        "# app\nedited: 9\nt:\n  app: 2\napp: true\n",
    );
}

#[test]
fn an_empty_mapping_left_by_a_prune_is_filled_again() {
    let base = Some("{}\n");
    yaml_golden("# c\n{}\n", "x: 1\n", base, "# c\nx: 1\n");
    yaml_golden("{}\n", "x: 1\nt:\n  w: 2\n", base, "x: 1\nt:\n  w: 2\n");
    yaml_golden(
        "{}\r\n",
        "x: 1\nt:\n  w: 2\n",
        base,
        "x: 1\r\nt:\r\n  w: 2\r\n",
    );
    yaml_golden("---\n{}\n", "x: 1\n", base, "---\nx: 1\n");
    yaml_golden("{}\n...\n", "x: 1\n", base, "x: 1\n...\n");
    yaml_golden("{\n}\n", "x: 1\n", base, "x: 1\n");
    yaml_golden("--- {}\n", "x: 1\n", base, "---\nx: 1\n");
    yaml_golden("&r {}\n", "x: 1\n", base, "&r\nx: 1\n");
    yaml_golden("!!map {}\n", "x: 1\n", base, "!!map\nx: 1\n");
    yaml_golden("---\t{}\n", "x: 1\n", base, "---\nx: 1\n");
    yaml_golden("  {}\n", "x: 1\nt:\n  w: 2\n", base, "x: 1\nt:\n  w: 2\n");
}

#[test]
fn a_prune_that_empties_a_file_broken_by_bare_crs_keeps_its_comments() {
    for (target, expected) in [
        ("# keep me\r# and me\ra: 1\r", "# keep me\r# and me\r{}\n"),
        ("a: 1\r# keep", "# keep\n{}\n"),
        ("# keep\ra: 1\r...\r# end\r", "# keep\r{}\n...\r# end\r"),
    ] {
        yaml_golden_settles(target, "{}\n", Some("a: 1\n"), expected);
    }
}

#[test]
fn a_comment_only_target_with_nothing_to_prune_is_left_alone() {
    yaml_golden("# only\n", "{}\n", Some("a: 1\n"), "# only\n");
}

#[test]
fn whitespace_only_desired_is_still_absent() {
    let err = yaml_refuses("a: 1\n", " \n\n");
    assert!(err.contains("does not exist or is empty"), "got: {err}");
}

#[test]
fn a_prune_that_leaves_a_dangling_alias_is_still_refused() {
    let err = yaml_refuses_with_base("a: &x 1\nb: *x\n", "{}\n", Some("a: 1\n"));
    assert!(err.contains(DANGLING_ALIAS), "got: {err}");
}

#[test]
fn parse_failure_error_names_yaml() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "a: [1\n").unwrap();
    let err = stderr_of(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("DESIRED at"), "got: {err}");
    assert!(
        err.contains("is not valid YAML (line 2, column 1: "),
        "got: {err}"
    );
    // A quote the parser writes around what it expected prints as it is.
    assert!(err.contains("expected ',' or ']'"), "got: {err}");
}

/// The stderr of a run with `text` as TARGET or as DESIRED, the other side a
/// plain mapping. Asserts the TARGET was left untouched.
fn yaml_stderr(text: &str, side: Side) -> String {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    let (target_text, desired_text) = match side {
        Side::Target => (text, "a: 1\n"),
        Side::Desired => ("a: 1\n", text),
    };
    fs::write(&target, target_text).unwrap();
    fs::write(&desired, desired_text).unwrap();
    let err = stderr_of(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(fs::read_to_string(&target).unwrap(), target_text);
    err
}

#[derive(Clone, Copy, Debug)]
enum Side {
    Target,
    Desired,
}

#[test]
fn valid_yaml_the_codec_cannot_model_is_named_not_called_invalid() {
    for side in [Side::Target, Side::Desired] {
        let err = yaml_stderr("~: a\nb: !custom x\n", side);
        assert!(
            err.contains("is valid YAML but config-graft cannot reconcile a null mapping key"),
            "{side:?}: {err}"
        );
        assert!(!err.contains("not valid YAML"), "{side:?}: {err}");

        let err = yaml_stderr("a: !custom x\n", side);
        assert!(
            err.contains("is valid YAML but config-graft cannot reconcile a tagged value"),
            "{side:?}: {err}"
        );

        let err = yaml_stderr("a: 1\n---\nb: 2\n", side);
        assert!(
            err.contains("is valid YAML but config-graft cannot reconcile more than one document"),
            "{side:?}: {err}"
        );
    }
    assert!(yaml_stderr("~: a\n", Side::Desired).contains("DESIRED at"));
    assert!(yaml_stderr("~: a\n", Side::Target).contains("refusing to treat it as empty"));
}

#[test]
fn an_integer_outside_64_bits_is_refused_naming_its_key() {
    for side in [Side::Target, Side::Desired] {
        let err = yaml_stderr("ids:\n  big: 9223372036854775809\n", side);
        assert!(
            err.contains(
                "is valid YAML but its integer at `ids.big` is outside \
                 the 64-bit range config-graft holds integers in"
            ),
            "{side:?}: {err}"
        );
    }
}

#[test]
fn a_deeply_nested_target_is_refused_not_aborted() {
    // saphyr's own flow-level limit refuses this before the `MAX_DEPTH` scan
    // does; either has to, or the recursion aborts the process.
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    let deep = format!("a: {}{}\n", "[".repeat(50_000), "]".repeat(50_000));
    fs::write(&target, &deep).unwrap();
    fs::write(&desired, "b: 1\n").unwrap();

    let out = run(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(fs::read_to_string(&target).unwrap(), deep);
}

#[test]
fn a_first_apply_keeps_every_float_a_float() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(
        &desired,
        "a: 1.0\nb: .inf\nc: -.inf\nd: .nan\ne: -0.0\nf: 2.5\ng:\n  - 1.0\n  - 1e300\n",
    )
    .unwrap();

    let out = run(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "a: 1.0\nb: .inf\nc: -.inf\nd: .nan\ne: -0.0\nf: 2.5\ng:\n  - 1.0\n  - 1.0e+300\n"
    );
}

const STRINGS_THAT_LOOK_LIKE_OTHER_TYPES: &[u8] =
    b"mode: \"0o644\"\nlimit: \"+.inf\"\nflag: \"y\"\nday: \"2001-01-01\"\n\"on\": \"a\\u2028b\"\n";

const STRINGS_THAT_LOOK_LIKE_OTHER_TYPES_QUOTED: &str =
    "mode: \"0o644\"\nlimit: \"+.inf\"\nflag: \"y\"\nday: \"2001-01-01\"\n\"on\": \"a\\u2028b\"\n";

#[test]
fn a_first_apply_keeps_every_string_a_string() {
    let written = applies_then_settles(
        "yaml",
        b"",
        STRINGS_THAT_LOOK_LIKE_OTHER_TYPES,
        &[],
        "+ day = \"2001-01-01\"\n+ flag = \"y\"\n+ limit = \"+.inf\"\n+ mode = \"0o644\"\n\
         + on = \"a\\u2028b\"\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        STRINGS_THAT_LOOK_LIKE_OTHER_TYPES_QUOTED
    );
}

#[test]
fn an_in_place_edit_keeps_every_string_a_string() {
    yaml_golden(
        "x: 1\n",
        std::str::from_utf8(STRINGS_THAT_LOOK_LIKE_OTHER_TYPES).unwrap(),
        None,
        &format!("x: 1\n{STRINGS_THAT_LOOK_LIKE_OTHER_TYPES_QUOTED}"),
    );
}

#[test]
fn an_in_place_edit_writes_a_float_as_a_float() {
    yaml_golden(
        "a: 2.0  # keep\nb: 2.5\nz: 1\n",
        "a: 1.0\nb: .inf\nc: 1e-7\nd:\n  - 1.0\n  - -0.0\n",
        None,
        "a: 1.0  # keep\nb: .inf\nz: 1\nc: 1.0e-7\nd:\n  - 1.0\n  - -0.0\n",
    );
}

#[test]
fn a_diff_shows_a_float_as_it_is_written() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "a: 1.5\nb: 2.5\n").unwrap();
    fs::write(&desired, "a: .inf\nb: 1e-7\n").unwrap();

    let out = run(&[
        "yaml",
        "--diff",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "~ a: 1.5 => .inf\n~ b: 2.5 => 1.0e-7\n"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "a: .inf\nb: 1.0e-7\n");
}

// ----- nesting depth -----

/// A block sequence nested `depth` deep under the key `a`, written on one line
/// in compact form so the file stays small however deep it goes.
fn deep_block_sequence(depth: usize) -> String {
    format!("a:\n  {}x\n", "- ".repeat(depth))
}

/// A block mapping nested `depth` deep, each level an explicit `?` key holding
/// the next, in compact form on one line.
fn deep_block_mapping(depth: usize) -> String {
    format!("{}x\n", "? ".repeat(depth))
}

/// String-keyed block mappings nested `depth` deep, the root included, each
/// level one space deeper than the last.
fn deep_keyed_mapping(depth: usize) -> String {
    let mut text: String = (0..depth - 1)
        .map(|i| format!("{}k:\n", " ".repeat(i)))
        .collect();
    text.push_str(&format!("{}k: x\n", " ".repeat(depth - 1)));
    text
}

/// Anchors that each wrap the previous one in a flow sequence, so the text
/// nests two deep while the loaded document nests `1 + count` deep.
fn alias_chain(count: usize) -> String {
    let mut text = String::from("a0: &a0 [1]\n");
    for i in 1..count {
        text.push_str(&format!("a{i}: &a{i} [*a{}]\n", i - 1));
    }
    text
}

/// Run with `text` as TARGET or DESIRED and the other side a plain mapping, and
/// assert the run refuses as too deep (exit 1, not a stack-overflow abort) and
/// leaves TARGET untouched.
fn assert_refused_as_too_deep(text: &str, as_desired: bool) {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    let (target_text, desired_text) = if as_desired {
        ("a: 1\n", text)
    } else {
        (text, "b: 1\n")
    };
    fs::write(&target, target_text).unwrap();
    fs::write(&desired, desired_text).unwrap();
    let out = run(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "aborted instead of refusing: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("nests deeper than the 512 levels config-graft reads"),
        "got: {err}"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), target_text);
}

#[test]
fn a_deeply_nested_block_sequence_is_refused_not_aborted() {
    let deep = deep_block_sequence(100_000);
    assert_refused_as_too_deep(&deep, false);
    assert_refused_as_too_deep(&deep, true);
}

#[test]
fn a_deeply_nested_block_mapping_is_refused_not_aborted() {
    let deep = deep_block_mapping(100_000);
    assert_refused_as_too_deep(&deep, false);
    assert_refused_as_too_deep(&deep, true);
}

#[test]
fn nesting_one_past_the_cap_is_refused() {
    // The root mapping is one level, so 512 sequences under `a` make 513.
    assert_refused_as_too_deep(&deep_block_sequence(512), false);
    assert_refused_as_too_deep(&deep_keyed_mapping(513), false);
    assert_refused_as_too_deep(&deep_keyed_mapping(513), true);
}

#[test]
fn a_flow_collection_nests_as_deep_as_the_parser_reads() {
    let nested = |depth: usize| format!("a: {}1{}\n", "[".repeat(depth), "]".repeat(depth));
    let target = nested(255);
    yaml_golden(&target, "b: 1\n", None, &format!("{target}b: 1\n"));
    let err = yaml_stderr(&nested(256), Side::Target);
    assert!(err.contains("recursion limit exceeded"), "{err}");
}

#[test]
fn many_sibling_collections_are_not_nesting() {
    let fx = Fixture::new("yaml");
    let (target, desired) = (fx.target(), fx.desired());
    let wide = format!("items:\n{}", "  - a: 1\n".repeat(600));
    fs::write(&target, &wide).unwrap();
    fs::write(&desired, "b: 1\n").unwrap();
    let out = run(&["yaml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "a wide document was refused: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        format!("{wide}b: 1\n")
    );
}

#[test]
fn nesting_built_from_aliases_counts_toward_the_cap() {
    assert_refused_as_too_deep(&alias_chain(512), false);
    assert_refused_as_too_deep(&alias_chain(512), true);
}

#[test]
fn aliases_that_would_expand_past_the_budget_are_refused() {
    let mut bomb = String::from("l0: &l0 [x, x, x, x, x, x, x, x, x, x]\n");
    for level in 1..=5 {
        let aliases = vec![format!("*l{}", level - 1); 10].join(", ");
        bomb.push_str(&format!("l{level}: &l{level} [{aliases}]\n"));
    }
    for side in [Side::Target, Side::Desired] {
        let err = yaml_stderr(&bomb, side);
        assert!(
            err.contains(
                "expands past the 256 MiB config-graft reads once each value it shares is \
                 copied into every place that uses it"
            ),
            "{side:?}: {err}"
        );
    }
}

#[test]
fn a_document_at_the_depth_cap_reconciles_end_to_end() {
    for at_cap in [
        deep_block_sequence(511),
        deep_keyed_mapping(512),
        alias_chain(511),
    ] {
        let fx = Fixture::new("yaml");
        let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
        fs::write(&target, &at_cap).unwrap();
        fs::write(&desired, "b: 1\n").unwrap();
        fs::write(&base, &at_cap).unwrap();
        let out = run(&[
            "yaml",
            "--diff",
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
            base.to_str().unwrap(),
        ]);
        assert!(
            out.status.success(),
            "a document at the cap did not survive a run: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "b: 1\n");
    }
}

#[test]
fn a_negative_zero_is_written_in_place() {
    // tests/matrix.rs checks the value; this pins the text the edit writes.
    let written = applies_then_settles(
        "yaml",
        b"z: 0.0  # keep\napp: true\n",
        b"z: -0.0\n",
        &[],
        "~ z: 0.0 => -0.0\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "z: -0.0  # keep\napp: true\n"
    );
}
