//! TOML CLI integration tests.

use std::fs;

mod common;
use common::{applies_then_settles, run, stderr_of, Fixture};

/// Parse TOML text and read a top-level value back as a string for assertions.
fn doc(text: &str) -> toml_edit::DocumentMut {
    text.parse().expect("valid TOML output")
}

#[test]
fn creates_missing_target_with_parents() {
    let fx = Fixture::new("toml");
    let target = fx.dir().join("nested/dir/config.toml");
    let desired = fx.desired();
    fs::write(&desired, "a = 1\n").unwrap();

    let out = run(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert_eq!(fs::read_to_string(&target).unwrap(), "a = 1\n");
}

#[test]
fn first_apply_emits_canonical_nested_tables() {
    let fx = Fixture::new("toml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "").unwrap(); // empty target -> canonical emit
    fs::write(
        &desired,
        "[server]\nhost = \"0.0.0.0\"\nport = 8080\n\n[server.tls]\nenabled = true\n",
    )
    .unwrap();

    let out = run(&[
        "toml",
        "--stdout",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let printed = String::from_utf8(out.stdout).unwrap();
    let d = doc(&printed);
    assert_eq!(d["server"]["port"].as_integer(), Some(8080));
    assert_eq!(d["server"]["tls"]["enabled"].as_bool(), Some(true));
}

#[test]
fn preserves_comments_when_changing_a_value() {
    // The headline behavior: a changed scalar keeps its inline comment, and
    // unrelated comment lines survive untouched.
    let fx = Fixture::new("toml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(
        &target,
        "# database\n[db]\nhost = \"localhost\"\nport = 5432  # default\n",
    )
    .unwrap();
    fs::write(&desired, "[db]\nhost = \"localhost\"\nport = 5433\n").unwrap();

    let out = run(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "# database\n[db]\nhost = \"localhost\"\nport = 5433  # default\n"
    );
}

#[test]
fn apply_is_idempotent() {
    let fx = Fixture::new("toml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "# keep\na = 1  # inline\n").unwrap();
    fs::write(&desired, "a = 2\n").unwrap();

    assert!(
        run(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    // Second run changes nothing.
    let out = run(&[
        "toml",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));
    // Comments survived the first apply.
    let text = fs::read_to_string(&target).unwrap();
    assert!(text.contains("# keep"), "{text}");
    assert!(text.contains("# inline"), "{text}");
}

#[test]
fn datetime_round_trips_unchanged() {
    let fx = Fixture::new("toml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "when = 1979-05-27T07:32:00Z\nn = 1\n").unwrap();
    fs::write(&desired, "when = 1979-05-27T07:32:00Z\nn = 2\n").unwrap();

    let out = run(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    let text = fs::read_to_string(&target).unwrap();
    assert!(text.contains("when = 1979-05-27T07:32:00Z"), "{text}");
    assert_eq!(doc(&text)["n"].as_integer(), Some(2));
}

// `Z` and `+00:00` were two values, so an array held one instant twice and a date the
// app spelled the other way was never pruned.
#[test]
fn a_utc_datetime_spelled_another_way_is_not_a_change() {
    let fx = Fixture::new("toml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let paths = [&target, &desired, &base].map(|path| path.to_str().unwrap().to_owned());
    let offset = "at = 2020-01-01T00:00:00+00:00\nlist = [2020-01-01T00:00:00+00:00]\n";
    let zulu = "at = 2020-01-01T00:00:00Z\nlist = [2020-01-01T00:00:00Z]\n";

    fs::write(&target, format!("{offset}app = 1\n")).unwrap();
    fs::write(&desired, format!("{zulu}new = 2\n")).unwrap();
    let out = run(&["toml", "--diff", &paths[0], &paths[1]]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "+ new = 2\n");
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        format!("{offset}app = 1\nnew = 2\n")
    );

    fs::write(&base, zulu).unwrap();
    fs::write(&desired, "").unwrap();
    let out = run(&["toml", &paths[0], &paths[1], &paths[2]]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "app = 1\nnew = 2\n");

    // Of the two copies the first stays, moved, with its spelling and its comment.
    let list = "at = [\n  2020-01-01T00:00:00+00:00, # 1\n  1,\n  2020-01-01T00:00:00Z, # 2\n]\n";
    fs::write(&target, list).unwrap();
    fs::write(&base, list).unwrap();
    fs::write(&desired, "at = [1, 2020-01-01T00:00:00Z]\n").unwrap();
    let out = run(&["toml", &paths[0], &paths[1], &paths[2]]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "at = [\n  1,\n  2020-01-01T00:00:00+00:00, # 1\n]\n"
    );
}

#[test]
fn keeps_target_key_order_and_appends_new_keys() {
    let fx = Fixture::new("toml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "c = 1\n\n[b]\nz = 1\ny = 2\n").unwrap();
    fs::write(&desired, "q = 5\na = 2\n\n[b]\nx = 3\nw = 4\n").unwrap();

    let out = run(&[
        "toml",
        "--stdout",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "c = 1\nq = 5\na = 2\n\n[b]\nz = 1\ny = 2\nx = 3\nw = 4\n"
    );
}

#[test]
fn invalid_desired_exits_one_and_names_toml() {
    let fx = Fixture::new("toml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "= not valid\n").unwrap();

    let err = stderr_of(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        err.contains("is not valid TOML (line 1, column 1: "),
        "got: {err}"
    );
}

#[test]
fn a_toml_syntax_error_reads_on_one_line() {
    let fx = Fixture::new("toml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "[a\n").unwrap();
    let err = stderr_of(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        err.contains(
            "is not valid TOML (line 1, column 3: invalid table header; expected `.`, `]`)"
        ),
        "got: {err}"
    );

    fs::write(&desired, "\"a\\nb\" = 1\n\"a\\nb\" = 2\n").unwrap();
    let err = stderr_of(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("duplicate key `a\\nb`"), "got: {err}");

    fs::write(&desired, "a = ").unwrap();
    let err = stderr_of(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        err.contains("is not valid TOML (line 1, column 5);"),
        "got: {err}"
    );
}

#[test]
fn an_empty_desired_prunes_managed_keys_rather_than_failing() {
    // TOML's empty document is a valid empty table, so an empty DESIRED is how a
    // caller unmanages everything.
    let fx = Fixture::new("toml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());

    fs::write(&target, "managed = \"old\"\nuser = \"keep\"\n").unwrap();
    fs::write(&base, "managed = \"old\"\n").unwrap();
    fs::write(&desired, "   \n").unwrap();

    let out = run(&[
        "toml",
        "--base",
        base.to_str().unwrap(),
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "an empty DESIRED was refused: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let written = fs::read_to_string(&target).unwrap();
    assert!(
        !written.contains("managed"),
        "managed key not pruned: {written}"
    );
    assert!(written.contains("user"), "user key was lost: {written}");
}

#[test]
fn a_deeply_nested_target_is_refused_not_aborted() {
    // TOML relies on toml_edit's own nesting limit, not the engine's `MAX_DEPTH`;
    // a parser upgrade that raised it would let the recursion abort the process.
    let fx = Fixture::new("toml");
    let (target, desired) = (fx.target(), fx.desired());
    let deep = format!("a = {}{}\n", "[".repeat(50_000), "]".repeat(50_000));
    fs::write(&target, &deep).unwrap();
    fs::write(&desired, "b = 1\n").unwrap();

    let out = run(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(fs::read_to_string(&target).unwrap(), deep);
}

/// Fifty nested `[[...]]` headers parse, but a first apply writes the arrays of
/// tables inline, a hundred levels deep, past the nesting the parser accepts.
#[test]
fn a_first_apply_that_would_not_read_back_is_refused() {
    let headers: Vec<String> = (1..=50)
        .map(|depth| {
            let path: Vec<String> = (1..=depth).map(|level| format!("k{level}")).collect();
            format!("[[{}]]\n", path.join("."))
        })
        .collect();
    let desired_text = format!("{}leaf = 1\n", headers.concat());
    for existing in [None, Some("")] {
        let fx = Fixture::new("toml");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&desired, &desired_text).unwrap();
        if let Some(text) = existing {
            fs::write(&target, text).unwrap();
        }

        let out = run(&["toml", target.to_str().unwrap(), desired.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(1), "{existing:?}: {out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "config-graft: cannot safely edit this TOML: what a first apply would write \
             does not parse, as when arrays of tables written inline nest deeper than \
             the parser accepts; aborting rather than risk corrupting the file\n",
            "{existing:?}"
        );
        assert_eq!(fs::read_to_string(&target).ok().as_deref(), existing);
    }
}

/// Prune `base` out of `target` towards `desired`, which declares a table that
/// the prune empties: the write keeps it as `expected`, and the next run, with
/// `desired` as its BASE, is `--check` clean.
fn declared_empty_table_survives(
    target_text: &str,
    desired_text: &str,
    base_text: &str,
    expected: &str,
) {
    let fx = Fixture::new("toml");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target, target_text).unwrap();
    fs::write(&desired, desired_text).unwrap();
    fs::write(&base, base_text).unwrap();
    let paths = [
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];

    let out = run(&[&["toml"], &paths[..]].concat());
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), expected);

    fs::copy(&desired, &base).unwrap();
    let out = run(&[&["toml", "--check"], &paths[..]].concat());
    assert_eq!(
        out.status.code(),
        Some(0),
        "the declared table is not re-added"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), expected);
}

#[test]
fn a_table_desired_declares_empty_survives_the_prune() {
    declared_empty_table_survives(
        "app = true\n\n[a]\nb = 1\n",
        "[a]\n",
        "[a]\nb = 1\n",
        "app = true\n\n[a]\n",
    );
}

#[test]
fn a_dotted_table_desired_declares_empty_survives_the_prune() {
    declared_empty_table_survives(
        "app = true\na.b = 1\n",
        "[a]\n",
        "a.b = 1\n",
        "app = true\n\n[a]\n",
    );
}

#[test]
fn a_table_the_app_already_emptied_survives_the_prune() {
    for (target_text, base_text, expected) in [
        (
            "app = true\n\n[a]\n",
            "[a.b]\nc = 1\n",
            "app = true\n\n[a]\n",
        ),
        (
            "app = true\n\n[a.b]\n",
            "[a.b]\nc = 1\n",
            "app = true\n\n[a.b]\n",
        ),
        (
            "app = true\n\n[a]\nx = 1\n\n[a.b]\n",
            "[a]\nx = 1\n[a.b]\nc = 1\n",
            "app = true\n\n[a]\n\n[a.b]\n",
        ),
    ] {
        let fx = Fixture::new("toml");
        let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
        fs::write(&target, target_text).unwrap();
        fs::write(&desired, "").unwrap();
        fs::write(&base, base_text).unwrap();

        let out = run(&[
            "toml",
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
            base.to_str().unwrap(),
        ]);
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), expected);
    }
}

#[test]
fn an_implicit_table_desired_declares_empty_survives_the_prune() {
    declared_empty_table_survives(
        "app = true\n[a.b]\nc = 1\n",
        "[a]\n",
        "[a.b]\nc = 1\n",
        "app = true\n\n[a]\n",
    );
}

#[test]
fn a_negative_zero_is_written_in_place() {
    // tests/matrix.rs checks the values; this pins the text the edit writes.
    let replaced = applies_then_settles(
        "toml",
        b"z = 0.0 # keep\napp = true\n",
        b"z = -0.0\n",
        &[],
        "~ z: 0.0 => -0.0\n",
    );
    assert_eq!(
        String::from_utf8(replaced).unwrap(),
        "z = -0.0 # keep\napp = true\n"
    );
    let members = applies_then_settles(
        "toml",
        b"a = [0.0]\n",
        b"a = [-0.0]\n",
        &[],
        "~ a: [0.0] => [0.0,-0.0]\n",
    );
    assert_eq!(String::from_utf8(members).unwrap(), "a = [0.0, -0.0]\n");
}

#[test]
fn diff_shows_a_non_finite_float_as_toml_spells_it() {
    let written = applies_then_settles(
        "toml",
        b"up = 1.0\ndown = 1.0\nodd = 1.0\nneg = 1.0\n",
        b"up = inf\ndown = -inf\nodd = nan\nneg = -nan\n",
        &[],
        "~ down: 1.0 => -inf\n~ neg: 1.0 => -nan\n~ odd: 1.0 => nan\n~ up: 1.0 => inf\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "up = inf\ndown = -inf\nodd = nan\nneg = -nan\n"
    );
}

#[test]
fn a_byte_order_mark_is_kept() {
    let written = applies_then_settles(
        "toml",
        "\u{feff}# c\na = 1\n".as_bytes(),
        b"a = 2\nb = 3\n",
        &[],
        "~ a: 1 => 2\n+ b = 3\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "\u{feff}# c\na = 2\nb = 3\n"
    );
}
