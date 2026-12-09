//! plist CLI integration tests.

use std::fs;

mod common;
use common::{applies_then_settles, run, stderr_of, Fixture};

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

fn read_plist(path: &std::path::Path) -> plist::Value {
    plist::Value::from_file(path).expect("parse plist")
}

#[test]
fn a_binary_target_keeps_its_encoding() {
    // The app owns the file, and its encoding is part of what it owns: re-encoding
    // a whole binary plist as XML is the least minimal write there is, and it is
    // what floors the app's dates and puts its own bytes out of reach (issue #43).
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    let f = fs::File::create(&target).unwrap();
    pdict(vec![("a", pint(1)), ("keep", plist::Value::Boolean(true))])
        .to_writer_binary(f)
        .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());

    let bytes = fs::read(&target).unwrap();
    assert!(
        bytes.starts_with(b"bplist0"),
        "expected the binary encoding to be kept"
    );
    assert_eq!(
        read_plist(&target),
        pdict(vec![("a", pint(2)), ("keep", plist::Value::Boolean(true))])
    );
}

#[test]
fn an_empty_xml_desired_prunes_a_binary_target_and_keeps_it_binary() {
    // The Nix modules prune a removed `managedPlist` entry against an empty XML
    // `<dict/>`: the managed key goes, the app's stays, and the binary target is
    // still written as binary, since the write follows the target (issue #43).
    let fx = Fixture::new("plist");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());

    let f = fs::File::create(&target).unwrap();
    pdict(vec![("managed", pint(1)), ("app", pint(2))])
        .to_writer_binary(f)
        .unwrap();
    fs::write(
        &desired,
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
            "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
            "<plist version=\"1.0\">\n<dict/>\n</plist>\n",
        ),
    )
    .unwrap();
    pdict(vec![("managed", pint(1))])
        .to_file_xml(&base)
        .unwrap();

    let out = run(&[
        "plist",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(fs::read(&target).unwrap().starts_with(b"bplist0"));
    assert_eq!(read_plist(&target), pdict(vec![("app", pint(2))]));
}

#[test]
fn an_xml_target_keeps_its_encoding() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    pdict(vec![("a", pint(1)), ("keep", plist::Value::Boolean(true))])
        .to_file_xml(&target)
        .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());

    let bytes = fs::read(&target).unwrap();
    assert!(bytes.starts_with(b"<?xml"), "expected XML output");
    assert_eq!(
        read_plist(&target),
        pdict(vec![("a", pint(2)), ("keep", plist::Value::Boolean(true))])
    );
}

#[test]
fn an_absent_target_is_written_as_xml() {
    // Nothing to follow, so the run falls back to the canonical encoding.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert!(
        fs::read(&target).unwrap().starts_with(b"<?xml"),
        "expected XML output"
    );
}

#[test]
fn plist_format_xml_rewrites_a_binary_target() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    let f = fs::File::create(&target).unwrap();
    pdict(vec![("a", pint(1)), ("keep", plist::Value::Boolean(true))])
        .to_writer_binary(f)
        .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(
        fs::read(&target).unwrap().starts_with(b"<?xml"),
        "expected XML output"
    );
    assert_eq!(
        read_plist(&target),
        pdict(vec![("a", pint(2)), ("keep", plist::Value::Boolean(true))])
    );
}

#[test]
fn plist_format_binary_rewrites_an_xml_target() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    pdict(vec![("a", pint(1))]).to_file_xml(&target).unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(
        fs::read(&target).unwrap().starts_with(b"bplist0"),
        "expected binary output"
    );
}

#[test]
fn diff_renders_plist_date_and_data_tokens() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![("x", pint(1))]).to_file_xml(&target).unwrap();
    pdict(vec![("blob", plist::Value::Data(vec![1, 2, 3]))])
        .to_file_xml(&desired)
        .unwrap();

    let out = run(&[
        "plist",
        "--stdout",
        "--diff",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let stderr_and_out = String::from_utf8_lossy(&out.stdout);
    assert!(
        stderr_and_out.contains("+ blob = <data 3 bytes>"),
        "diff should show a data token, got:\n{stderr_and_out}"
    );
}

#[test]
fn merge_conflict_path_uses_colon_separator() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    // A nested dict holds an array reordered contradictorily -> a `merge` conflict.
    // plist paths use `:` (PlistBuddy), so the warning names `config:tags`, not `.`.
    let arr = |a: &str, b: &str| {
        plist::Value::Array(vec![
            plist::Value::String(a.to_string()),
            plist::Value::String(b.to_string()),
        ])
    };
    pdict(vec![("config", pdict(vec![("tags", arr("x", "y"))]))])
        .to_file_xml(&target)
        .unwrap();
    pdict(vec![("config", pdict(vec![("tags", arr("y", "x"))]))])
        .to_file_xml(&desired)
        .unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("contradictory reorder"), "stderr was: {err}");
    assert!(err.contains("`config:tags`"), "stderr was: {err}"); // `:` not `.`
}

// ----- binary output (--plist-format binary) -----

#[test]
fn binary_output_is_binary_and_round_trips() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![("a", pint(1)), ("keep", plist::Value::Boolean(true))])
        .to_file_xml(&target)
        .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());

    // The file is now a binary plist (`bplist00` magic) ...
    assert!(
        fs::read(&target).unwrap().starts_with(b"bplist00"),
        "expected binary plist output"
    );
    // ... and round-trips to the reconciled value (read accepts binary).
    assert_eq!(
        read_plist(&target),
        pdict(vec![("a", pint(2)), ("keep", plist::Value::Boolean(true))])
    );
}

#[test]
fn binary_desired_with_control_char_key_round_trips() {
    // NSUserKeyEquivalents-style: menu-path keys joined by ESC (0x1B), which is
    // illegal in XML 1.0 and so can only live in a *binary* DESIRED. A binary write
    // keeps it byte-exact so the control character survives.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    // Target starts empty (XML); the ESC-keyed entry can only come from binary.
    pdict(vec![]).to_file_xml(&target).unwrap();
    let esc_key = "\u{1b}Window\u{1b}New Window";
    pdict(vec![(esc_key, plist::Value::String("@~n".into()))])
        .to_file_binary(&desired)
        .unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());

    // Output is a binary plist carrying the raw ESC byte ...
    let bytes = fs::read(&target).unwrap();
    assert!(
        bytes.starts_with(b"bplist00"),
        "expected binary plist output"
    );
    assert!(bytes.contains(&0x1b), "ESC byte must survive in the output");
    // ... and round-trips to the reconciled value.
    assert_eq!(
        read_plist(&target),
        pdict(vec![(esc_key, plist::Value::String("@~n".into()))])
    );

    // A second --check is a no-op: the ESC value reconciles clean and the binary
    // write is deterministic.
    let out = run(&[
        "plist",
        "--check",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn binary_output_is_idempotent() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![("a", pint(1))]).to_file_xml(&target).unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    // First binary apply changes the file; a second --check is a no-op (exit 0),
    // which only holds if the binary writer is deterministic.
    assert!(run(&[
        "plist",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap()
    ])
    .status
    .success());
    let out = run(&[
        "plist",
        "--check",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn stdout_with_binary_output_writes_binary() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![("a", pint(1))]).to_file_xml(&target).unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&[
        "plist",
        "--stdout",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(
        out.stdout.starts_with(b"bplist00"),
        "stdout should be binary"
    );
    // --stdout leaves the target (still XML) untouched.
    assert!(fs::read(&target).unwrap().starts_with(b"<?xml"));
}

#[test]
fn merge_key_scoped_path_uses_the_plist_separator() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let item = |x: &str| pdict(vec![("id", pint(1)), ("x", plist::Value::String(x.into()))]);
    let doc = |x: &str| {
        pdict(vec![(
            "a",
            pdict(vec![("items", plist::Value::Array(vec![item(x)]))]),
        )])
    };
    doc("old").to_file_xml(&target).unwrap();
    doc("new").to_file_xml(&desired).unwrap();

    // plist path segments are joined by `:` (PlistBuddy-style), the same separator
    // the tool prints elsewhere.
    let out = run(&[
        "plist",
        "--merge-key",
        "a:items=id",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    // Keyed by `id` -> one merged record with the updated field, not two entries.
    assert_eq!(read_plist(&target), doc("new"));
}

/// A date carrying a sub-second component -- what a domain snapshotted with
/// `defaults export` (a binary plist, dates as `f64` seconds since 2001) yields.
fn fractional_date() -> plist::Value {
    plist::Value::Date(plist::Date::from(
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(1_000_000, 500_000_000),
    ))
}

#[test]
fn xml_write_emits_whole_second_dates_cfpropertylist_can_parse() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    // The app owns the date; config-graft only passes it through. A *binary*
    // target is the only source of one -- CFPropertyList could never have produced
    // an XML plist carrying a fraction -- so forcing XML is what puts the two
    // together.
    pdict(vec![("SULastCheckTime", fractional_date()), ("a", pint(1))])
        .to_file_binary(&target)
        .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let xml_run = [
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ];
    let out = run(&xml_run);
    assert!(out.status.success());

    let written = fs::read_to_string(&target).unwrap();
    assert!(
        written.contains("<date>1970-01-12T13:46:40Z</date>"),
        "expected a whole-second date, got:\n{written}"
    );
    // Reshaping a value config-graft only passes through is not done silently.
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(
            "`SULastCheckTime` in TARGET: <date 1970-01-12T13:46:40.5Z> \
                      was read as <date 1970-01-12T13:46:40Z>"
        ),
        "stderr was: {err}"
    );
    assert!(err.contains("--plist-format binary"), "stderr was: {err}");

    // Re-applying is a no-op: the truncated date is already what we would write.
    let before = fs::read(&target).unwrap();
    let out = run(&xml_run);
    assert!(out.status.success());
    assert_eq!(fs::read(&target).unwrap(), before);
}

/// Write a binary plist carrying a sub-second date, as `defaults export` does.
fn write_fractional_binary(path: &std::path::Path, extra: Vec<(&str, plist::Value)>) {
    let mut pairs = vec![("k", fractional_date())];
    pairs.extend(extra);
    pdict(pairs).to_file_binary(path).unwrap();
}

#[test]
fn a_managed_date_key_is_prunable_after_an_xml_write() {
    // Flooring must not desync TARGET from BASE: pruning only fires when the live
    // value still equals BASE's, so a date floored on write but fractional in BASE
    // would strand the key in the user's file forever.
    let fx = Fixture::new("plist");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());

    write_fractional_binary(&desired, vec![("a", pint(1))]);
    write_fractional_binary(&base, vec![("a", pint(1))]);
    pdict(vec![]).to_file_xml(&target).unwrap();

    // First apply lands the managed date.
    assert!(
        run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert!(read_plist(&target)
        .as_dictionary()
        .unwrap()
        .contains_key("k"));

    // Drop `k` from DESIRED; with BASE still holding it, it must be pruned.
    pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();
    let out = run(&[
        "plist",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let after = read_plist(&target);
    assert!(
        !after.as_dictionary().unwrap().contains_key("k"),
        "managed date key should be pruned, got: {after:?}"
    );
}

#[test]
fn diff_and_check_agree_on_a_fractional_desired_date() {
    // `--diff` reads the reconciled nodes and `--check` compares bytes; if only
    // the byte path floors, --diff reports a change forever that --check refuses
    // to make, and a "loop until clean" caller never terminates.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    write_fractional_binary(&desired, vec![]);
    pdict(vec![]).to_file_xml(&target).unwrap();
    assert!(
        run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );

    // Settled: --check reports nothing pending ...
    let out = run(&[
        "plist",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));

    // ... so --diff must not claim one either.
    let out = run(&[
        "plist",
        "--stdout",
        "--diff",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let diff = String::from_utf8_lossy(&out.stdout);
    let changes: Vec<&str> = diff.lines().filter(|l| l.starts_with('~')).collect();
    assert!(
        changes.is_empty(),
        "--check saw no change but --diff reported: {changes:?}"
    );
}

#[test]
fn binary_write_keeps_sub_second_dates() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    pdict(vec![("SULastCheckTime", fractional_date()), ("a", pint(1))])
        .to_file_xml(&target)
        .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert_eq!(
        read_plist(&target),
        pdict(vec![("SULastCheckTime", fractional_date()), ("a", pint(2))])
    );
    // Nothing was rewritten, so nothing to warn about.
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

#[test]
fn diff_shows_the_floor_it_is_about_to_write() {
    // The other direction of the same trap: `--check` compares bytes against the
    // file on disk, so a fractional date it will floor counts as a pending change.
    // `--diff` must show that change rather than the empty diff it would print by
    // comparing two already-floored nodes.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    // The managed key already matches, so the date is the only pending change.
    pdict(vec![("k", fractional_date()), ("a", pint(1))])
        .to_file_xml(&target)
        .unwrap();
    pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();

    let out = run(&[
        "plist",
        "--stdout",
        "--diff",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let diff = String::from_utf8_lossy(&out.stdout);
    assert!(
        diff.contains("~ k: <date 1970-01-12T13:46:40.5Z> => <date 1970-01-12T13:46:40Z>"),
        "--diff hid the floor it is about to write:\n{diff}"
    );
}

/// A date `nanos` past `secs` after the epoch.
fn instant(secs: u64, nanos: u32) -> plist::Value {
    plist::Value::Date(plist::Date::from(
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(secs, nanos),
    ))
}

#[test]
fn flooring_that_collapses_two_instants_warns_and_writes() {
    // Flooring happens before array membership, and membership is a set, so two
    // instants that differed only below the second become one element. Say so --
    // the same normalization is what keeps TARGET comparable to BASE, so refusing
    // would strand the run instead.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    let checks = plist::Value::Array(vec![instant(1_000_000, 0), instant(1_000_000, 500_000_000)]);
    pdict(vec![("checks", checks)])
        .to_file_binary(&target)
        .unwrap();
    pdict(vec![("checks", plist::Value::Array(vec![instant(0, 0)]))])
        .to_file_xml(&desired)
        .unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("array `checks` held 2 values that normalizing made identical"),
        "stderr was: {err}"
    );
    assert!(err.contains("--plist-format binary"), "stderr was: {err}");

    // One of the two instants is gone; the DESIRED element is the other survivor.
    let plist::Value::Dictionary(d) = read_plist(&target) else {
        panic!("expected a dictionary");
    };
    let plist::Value::Array(kept) = d.get("checks").unwrap().clone() else {
        panic!("expected an array");
    };
    assert_eq!(kept.len(), 2, "got: {kept:?}");
}

#[test]
fn a_value_xml_cannot_represent_is_refused_not_mangled() {
    // macOS's own parser tolerates a raw ESC in XML, so emitting one would produce
    // a file that works here and is invalid to every conforming parser. Refuse.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    let esc_key = "\u{1b}Window\u{1b}New Window";
    pdict(vec![]).to_file_xml(&target).unwrap();
    pdict(vec![(
        "NSUserKeyEquivalents",
        pdict(vec![(esc_key, plist::Value::String("@~n".into()))]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let before = fs::read(&target).unwrap();
    let err = stderr_of(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("U+001B"), "got: {err}");
    assert!(err.contains("--plist-format binary"), "got: {err}");
    // The message names the key, with the control byte escaped rather than echoed.
    assert!(
        err.contains(&format!(
            r#"NSUserKeyEquivalents:"{bs}u001bWindow{bs}u001bNew Window""#,
            bs = '\\'
        )),
        "got: {err}"
    );
    assert!(
        !err.as_bytes().contains(&27u8),
        "raw ESC reached the terminal"
    );
    assert_eq!(fs::read(&target).unwrap(), before);

    // The same run as binary is fine -- that is what the flag is for.
    let out = run(&[
        "plist",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
}

#[test]
fn an_unmanaged_array_is_never_refused_for_a_floor_collapse() {
    // The array is absent from DESIRED, so the reconcile copies it through
    // untouched and both instants survive. Refusing here would fail every
    // activation over app data the user does not own and cannot edit out.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    pdict(vec![
        (
            "RecentChecks",
            plist::Value::Array(vec![instant(1_000_000, 0), instant(1_000_000, 500_000_000)]),
        ),
        ("managed", pint(1)),
    ])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![("managed", pint(2))])
        .to_file_xml(&desired)
        .unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success(), "refused an array nothing would drop");

    let plist::Value::Dictionary(d) = read_plist(&target) else {
        panic!("expected a dictionary");
    };
    let plist::Value::Array(checks) = d.get("RecentChecks").unwrap().clone() else {
        panic!("expected an array");
    };
    // Both survive -- floored to the same second, but an unmanaged array keeps
    // its duplicates.
    assert_eq!(checks.len(), 2, "got: {checks:?}");
}

#[test]
fn a_collapse_across_target_and_desired_warns() {
    // Neither array repeats a value on its own, so the loss only appears once
    // membership unions them: TARGET's whole second and DESIRED's fractional one
    // floor together and the merge keeps a single element.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    pdict(vec![(
        "checks",
        plist::Value::Array(vec![instant(1_000_000, 0)]),
    )])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![(
        "checks",
        plist::Value::Array(vec![instant(1_000_000, 500_000_000)]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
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
    let fx = Fixture::new("plist");
    let quiet = |name: &str,
                 target_value: plist::Value,
                 desired: plist::Value,
                 base: Option<plist::Value>| {
        let target = fx.dir().join(format!("{name}-t.plist"));
        let desired_path = fx.dir().join(format!("{name}-d.plist"));
        let base_path = fx.dir().join(format!("{name}-b.plist"));
        pdict(vec![(name, target_value), ("a", pint(1))])
            .to_file_binary(&target)
            .unwrap();
        desired.to_file_binary(&desired_path).unwrap();
        let mut args = vec![
            "plist",
            "--plist-format",
            "xml",
            target.to_str().unwrap(),
            desired_path.to_str().unwrap(),
        ];
        if let Some(base) = base {
            base.to_file_binary(&base_path).unwrap();
            args.push(base_path.to_str().unwrap());
        }
        let out = run(&args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name} failed the run:\n{err}");
        assert!(
            err.contains("was read as"),
            "{name} floored nothing, so it tests nothing:\n{err}"
        );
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

#[test]
fn a_diagnostic_about_a_nested_value_does_not_echo_a_control_byte() {
    // The key is escaped for its own message, but the path also has to be escaped
    // on the way down, or anything reported *under* a control-bearing key emits the
    // raw byte and the reader's terminal interprets it.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let esc = char::from(27u8);

    pdict(vec![(
        &format!("{esc}K")[..],
        pdict(vec![("keep", plist::Value::String("x".into()))]),
    )])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![(
        &format!("{esc}K")[..],
        pdict(vec![(
            "sub",
            plist::Value::String(format!("bad{}value", char::from(2u8))),
        )]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    let err = out.stderr;
    assert!(
        !err.contains(&27u8),
        "a raw ESC reached stderr: {}",
        String::from_utf8_lossy(&err)
    );
    assert!(
        !err.contains(&2u8),
        "a raw 0x02 reached stderr: {}",
        String::from_utf8_lossy(&err)
    );
}

/// An XML plist target whose body is `body`, written verbatim so a raw control
/// byte survives -- `plist`'s own writer escapes or refuses some of these.
fn xml_target(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(
        &path,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n{body}</dict>\n</plist>\n"
        ),
    )
    .unwrap();
    path
}

#[test]
fn a_byte_is_passed_through_only_while_the_file_still_carries_it() {
    // "Already there" is judged by position -- a value still where the file had it
    // is one this run did not put there -- but licensed by value, so relocating it
    // introduces nothing. When the target's own copy is pruned the byte becomes
    // this run's alone, and that is refused.
    let fx = Fixture::new("plist");
    let esc = char::from(27u8);
    let body = format!(
        "\t<key>a</key>\n\t<string>{esc}X</string>\n\t<key>keep</key>\n\t<integer>1</integer>\n"
    );

    let base = fx.base();
    pdict(vec![("a", plist::Value::String(format!("{esc}X")))])
        .to_file_binary(&base)
        .unwrap();

    // The original survives: relocating the same text is not introducing it.
    let moved = fx.dir().join("moved.plist");
    pdict(vec![("c", plist::Value::String(format!("{esc}X")))])
        .to_file_binary(&moved)
        .unwrap();
    let target = xml_target(fx.dir(), "keep.plist", &body);
    let out = run(&["plist", target.to_str().unwrap(), moved.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "relocation was refused: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // BASE prunes `a`, so nothing carries over and the byte is newly ours.
    let target = xml_target(fx.dir(), "pruned.plist", &body);
    let before = fs::read(&target).unwrap();
    let err = stderr_of(&[
        "plist",
        "--base",
        base.to_str().unwrap(),
        target.to_str().unwrap(),
        moved.to_str().unwrap(),
    ]);
    assert!(err.contains("U+001B"), "got: {err}");
    assert_eq!(fs::read(&target).unwrap(), before);
}

#[test]
fn a_key_that_renders_like_a_nested_path_does_not_license_a_byte() {
    // Positions are compared as key paths, not as their rendered form: a key called
    // `a:b` must not be mistaken for the nested path `a` -> `b`.
    let fx = Fixture::new("plist");
    let esc = char::from(27u8);
    let target = xml_target(
        fx.dir(),
        "config.plist",
        &format!("\t<key>a</key>\n\t<dict>\n\t\t<key>b</key>\n\t\t<string>{esc}X</string>\n\t</dict>\n\t<key>keep</key>\n\t<integer>1</integer>\n"),
    );
    let base = fx.base();
    pdict(vec![(
        "a",
        pdict(vec![("b", plist::Value::String(format!("{esc}X")))]),
    )])
    .to_file_binary(&base)
    .unwrap();
    let desired = fx.desired();
    pdict(vec![("a:b", plist::Value::String(format!("{esc}X")))])
        .to_file_binary(&desired)
        .unwrap();

    let before = fs::read(&target).unwrap();
    let err = stderr_of(&[
        "plist",
        "--base",
        base.to_str().unwrap(),
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(err.contains("U+001B"), "got: {err}");
    assert_eq!(fs::read(&target).unwrap(), before);
}

/// Stderr of an XML run where TARGET's `key` holds two dates within one second,
/// which flooring collapses, so the run warns of a collapse at `key` and succeeds.
fn collapse_stderr(key: &str) -> Vec<u8> {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![(
        key,
        plist::Value::Array(vec![
            instant(1_000_000, 200_000_000),
            instant(1_000_000, 700_000_000),
        ]),
    )])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![(
        key,
        plist::Value::Array(vec![instant(1_000_000, 0)]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    out.stderr
}

#[test]
fn a_control_bearing_key_keeps_its_collapse_diagnostic() {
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
fn a_date_refusal_names_its_nested_path_with_a_quoted_key() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let far_past =
        std::time::SystemTime::UNIX_EPOCH - std::time::Duration::from_secs(100_000_000_000);
    pdict(vec![(
        "outer",
        pdict(vec![(
            "[in]",
            pdict(vec![(
                "when",
                plist::Value::Date(plist::Date::from(far_past)),
            )]),
        )]),
    )])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![("a", pint(2))])
        .to_file_binary(&desired)
        .unwrap();

    let err = stderr_of(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(err.contains(r#"`outer:"[in]":when`"#), "got: {err}");
}

#[test]
fn a_date_outside_the_years_xml_can_spell_is_refused_not_a_panic() {
    // `plist`'s RFC 3339 formatter panics outside years 0..=9999, and 1.10 clamps
    // only the future end on read, so a pre-year-0 date reaches it.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let far_past =
        std::time::SystemTime::UNIX_EPOCH - std::time::Duration::from_secs(100_000_000_000);
    pdict(vec![
        ("when", plist::Value::Date(plist::Date::from(far_past))),
        ("a", pint(1)),
    ])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![("a", pint(2))])
        .to_file_binary(&desired)
        .unwrap();

    let before = fs::read(&target).unwrap();
    let err = stderr_of(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(err.contains("0 to 9999"), "got: {err}");
    assert_eq!(fs::read(&target).unwrap(), before);

    // Binary can hold it, so the run must succeed -- and rendering it for `--diff`
    // must not abort either. DESIRED replaces the date itself, so the diff has to
    // print the old value: rendering is where the formatter panics.
    let replaces = fx.dir().join("replaces.plist");
    pdict(vec![("when", plist::Value::String("replaced".into()))])
        .to_file_binary(&replaces)
        .unwrap();
    let out = run(&[
        "plist",
        "--plist-format",
        "binary",
        "--diff",
        target.to_str().unwrap(),
        replaces.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "binary run aborted: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_duplicate_is_reported_only_when_the_file_really_held_one() {
    // Normalization can make elements equal that the file distinguished, so the
    // duplicate report must not count those as repeats -- but must still count the
    // repeats the file genuinely held. Only the arrays vary.
    let fx = Fixture::new("plist");
    let whole = || vec![instant(1_000_000, 0)];

    let reports_for =
        |name: &str, target_elements: Vec<plist::Value>, desired_elements: Vec<plist::Value>| {
            let target = fx.dir().join(format!("{name}.plist"));
            let desired = fx.dir().join(format!("{name}-desired.plist"));
            pdict(vec![("l", plist::Value::Array(target_elements))])
                .to_file_binary(&target)
                .unwrap();
            pdict(vec![("l", plist::Value::Array(desired_elements))])
                .to_file_binary(&desired)
                .unwrap();
            // Forced, or `follow` keeps the binary target binary and floors nothing.
            let out = run(&[
                "plist",
                "--plist-format",
                "xml",
                target.to_str().unwrap(),
                desired.to_str().unwrap(),
            ]);
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .filter(|l| l.contains("times; array membership"))
                .count()
        };
    let reports = |name: &str, elements: Vec<plist::Value>| reports_for(name, elements, whole());

    // Two different instants floored together: the file held no duplicate.
    assert_eq!(
        reports(
            "distinct",
            vec![
                instant(1_000_000, 500_000_000),
                instant(1_000_000, 200_000_000)
            ]
        ),
        0
    );
    // One instant twice: a real duplicate, still worth saying.
    assert_eq!(
        reports(
            "repeated",
            vec![
                instant(1_000_000, 500_000_000),
                instant(1_000_000, 500_000_000)
            ]
        ),
        1
    );
    // One already whole, one floored onto it: again two different instants.
    assert_eq!(
        reports(
            "untouched",
            vec![instant(1_000_000, 0), instant(1_000_000, 500_000_000)]
        ),
        0
    );
    // A date inside a nested array floors onto the same value without being an
    // element of this array, so it must not discount the file's real repeat (#49).
    assert_eq!(
        reports(
            "nested",
            vec![
                plist::Value::Array(vec![instant(1_000_000, 200_000_000)]),
                instant(1_000_000, 700_000_000),
                instant(1_000_000, 700_000_000)
            ]
        ),
        1
    );
    // Two dictionaries that differ only below a second: no element repeated.
    let dict_at = |nanos| pdict(vec![("k", instant(1_000_000, nanos))]);
    assert_eq!(
        reports("dicts", vec![dict_at(200_000_000), dict_at(700_000_000)]),
        0
    );
    // DESIRED is normalized too, and its repeats are counted the same way.
    assert_eq!(
        reports_for(
            "desired-distinct",
            whole(),
            vec![
                instant(1_000_000, 200_000_000),
                instant(1_000_000, 700_000_000)
            ]
        ),
        0
    );
    assert_eq!(
        reports_for(
            "desired-repeated",
            whole(),
            vec![
                instant(1_000_000, 700_000_000),
                instant(1_000_000, 700_000_000)
            ]
        ),
        1
    );
}

#[test]
fn a_key_collision_made_by_the_floor_is_reported_as_a_collapse() {
    // Under `--merge-key`, records whose key dates differ only below a second share
    // one floored key: the file never held that key twice, but the merge still
    // keeps at most one of the records.
    let fx = Fixture::new("plist");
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
        let target = fx.dir().join(format!("{name}.plist"));
        let desired = fx.dir().join(format!("{name}-desired.plist"));
        let base = fx.dir().join(format!("{name}-base.plist"));
        records(target_ids, 1).to_file_binary(&target).unwrap();
        records(desired_ids, 100).to_file_binary(&desired).unwrap();
        // Forced, or `follow` keeps the binary target binary and floors nothing.
        let mut args = vec![
            "plist",
            "--plist-format",
            "xml",
            "--merge-key",
            "id",
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
        ];
        if let Some(base_ids) = base_ids {
            records(base_ids, 1).to_file_binary(&base).unwrap();
            args.push(base.to_str().unwrap());
        }
        let out = run(&args);
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{name}: {err}");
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
fn a_binary_target_is_refused_rather_than_rewritten_as_xml_with_the_byte() {
    // Rewriting a binary plist as XML emits every byte anew, so nothing in it is
    // "already written" and the pass-through cannot license it. Only reachable by
    // forcing the encoding now that `follow` keeps the target binary.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let esc = char::from(27u8);

    pdict(vec![(
        "NSUserKeyEquivalents",
        pdict(vec![(
            &format!("{esc}Window")[..],
            plist::Value::String("@~n".into()),
        )]),
    )])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let before = fs::read(&target).unwrap();
    let err = stderr_of(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(err.contains("U+001B"), "got: {err}");
    assert_eq!(fs::read(&target).unwrap(), before);
    assert!(before.starts_with(b"bplist00"));

    let out = run(&[
        "plist",
        "--plist-format",
        "binary",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
}

#[test]
fn a_byte_the_app_wrote_survives_a_default_run_on_a_binary_target() {
    // Issue #43: Preferences are binary, and one holding an ESC in its own
    // `NSUserKeyEquivalents` failed every activation because the run re-encoded it
    // as XML. Following the target's encoding is what makes the byte reachable.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let esc = char::from(27u8);
    let key = format!("{esc}Window");

    pdict(vec![(
        "NSUserKeyEquivalents",
        pdict(vec![(&key[..], plist::Value::String("@~n".into()))]),
    )])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "default run was refused: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        read_plist(&target),
        pdict(vec![
            (
                "NSUserKeyEquivalents",
                pdict(vec![(&key[..], plist::Value::String("@~n".into()))])
            ),
            ("a", pint(2)),
        ])
    );
}

#[test]
fn a_sub_second_date_the_app_owns_survives_a_default_run_on_a_binary_target() {
    // Issue #43's other half: a binary plist stores dates as `f64` seconds since
    // 2001, so a fraction is the norm, and an XML run floored one away on every
    // activation. Following the encoding leaves the app's value alone.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    write_fractional_binary(&target, vec![("a", pint(1))]);
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "default run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        read_plist(&target),
        pdict(vec![("k", fractional_date()), ("a", pint(2))])
    );
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("one-second resolution"),
        "nothing was floored, so nothing should be reported"
    );
}

#[test]
fn an_xml_target_opening_with_a_comment_can_still_carry_a_byte_xml_cannot_hold() {
    // An XML comment or a non-`xml` processing instruction ahead of the declaration
    // is well formed, and the `plist` crate reads such a file happily -- so what it
    // already holds is not this run's doing, however its prologue opens.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let esc = char::from(27u8);

    let xml = format!(
        "<!-- written by something that announces itself -->\n\
         <?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>NSUserKeyEquivalents</key>\n\t<dict>\n\
         \t\t<key>{esc}Window{esc}New Window</key>\n\t\t<string>@~n</string>\n\
         \t</dict>\n\
         \t<key>b</key>\n\t<integer>1</integer>\n</dict>\n</plist>\n"
    );
    fs::write(&target, &xml).unwrap();
    pdict(vec![("b", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "the prologue decided the run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("U+001B"), "the pass-through was silent: {err}");
    assert!(err.contains("warning"), "got: {err}");
    assert!(
        fs::read(&target).unwrap().contains(&27u8),
        "the key the app owns was dropped"
    );
}

#[test]
fn a_binary_target_is_named_as_the_reason_a_refused_value_could_not_carry() {
    // The refusal is the same either way, but the reason is not: a user whose file
    // is XML needs to see that its opening bytes are what decided the run.
    let fx = Fixture::new("plist");
    let desired = fx.desired();
    let esc = char::from(27u8);

    pdict(vec![(
        "NSUserKeyEquivalents",
        pdict(vec![(
            &format!("{esc}Window")[..],
            plist::Value::String("@~n".into()),
        )]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let binary = fx.dir().join("binary.plist");
    pdict(vec![("b", pint(1))]).to_file_binary(&binary).unwrap();
    let err = stderr_of(&[
        "plist",
        "--plist-format",
        "xml",
        binary.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(err.contains("U+001B"), "got: {err}");
    assert!(
        err.contains("binary plist"),
        "the binary target went unnamed: {err}"
    );

    // A first apply has nothing to carry for a reason of its own, so it says
    // nothing about the bytes on disk.
    let absent = fx.dir().join("absent.plist");
    let err = stderr_of(&["plist", absent.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("U+001B"), "got: {err}");
    assert!(
        !err.contains("not recognized") && !err.contains("binary plist"),
        "an absent target was blamed on its contents: {err}"
    );
}

#[test]
fn a_byte_xml_cannot_carry_that_is_passed_through_is_reported() {
    // Passing a byte through writes XML a conforming parser rejects -- a deliberate
    // trade, since refusing broke every activation, but not a silent one.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let esc = char::from(27u8);

    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>a</key>\n\t<string>{esc}x</string>\n\
         \t<key>b</key>\n\t<integer>1</integer>\n</dict>\n</plist>\n"
    );
    fs::write(&target, &xml).unwrap();
    pdict(vec![("b", pint(2))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(
            "config-graft: warning: `a` holds U+001B, which XML 1.0 cannot represent; \
             the file already holds it, so it is kept as it is, and an XML plist \
             holding it will not load in a conforming parser -- pass --plist-format \
             binary"
        ),
        "the pass-through was silent: {err}"
    );

    // Moving the same value to another key is not introducing it either.
    let moved = fx.dir().join("moved.plist");
    fs::write(&target, &xml).unwrap();
    pdict(vec![("c", plist::Value::String(format!("{esc}x")))])
        .to_file_binary(&moved)
        .unwrap();
    let out = run(&["plist", target.to_str().unwrap(), moved.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "relocating a value the file already holds was refused: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_value_already_on_disk_is_not_refused_when_the_run_introduces_nothing() {
    // macOS writes raw C0 controls into XML plists, and config-graft only passes
    // them through, so a run that introduces nothing must not fail on them.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let esc = char::from(27u8);

    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \t<key>NSUserKeyEquivalents</key>\n\t<dict>\n\
         \t\t<key>{esc}Window</key>\n\t\t<string>@~n</string>\n\t</dict>\n\
         \t<key>managed</key>\n\t<string>yes</string>\n</dict>\n</plist>\n"
    );
    std::fs::write(&target, &xml).unwrap();
    pdict(vec![("managed", plist::Value::String("yes".into()))])
        .to_file_xml(&desired)
        .unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "a pass-through run was refused: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        std::fs::read(&target).unwrap().contains(&27u8),
        "the ESC the app owns was dropped"
    );

    // `--check` must be able to report on the same file.
    let checked = run(&[
        "plist",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(checked.status.success());
}

#[test]
fn a_value_the_run_introduces_is_still_refused_and_names_the_key() {
    // Still refused when newly written, and the key is named with the byte escaped.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let esc = char::from(27u8);

    pdict(vec![]).to_file_xml(&target).unwrap();
    pdict(vec![(
        "NSUserKeyEquivalents",
        pdict(vec![(
            &format!("{esc}New")[..],
            plist::Value::String("@~x".into()),
        )]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let err = stderr_of(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("U+001B"), "got: {err}");
    assert!(
        err.contains(&format!(r#""{}u001bNew""#, '\\')),
        "the key should be named with the byte escaped, got: {err}"
    );
    assert!(
        !err.as_bytes().contains(&27u8),
        "the raw control byte must not reach the terminal"
    );
}

#[test]
fn a_target_in_neither_encoding_passes_a_byte_through_only_while_nothing_is_written() {
    // A bare `<dict>` and OpenStep text both parse, but neither opens the way an XML
    // plist does, so emitting the result -- a rewrite, or `--stdout` -- writes every
    // byte anew and is refused. A run that emits nothing has nothing to refuse.
    let esc = char::from(27u8);
    let bare_dict = format!(
        "<dict>\n\t<key>a</key>\n\t<string>{esc}x</string>\n\
         \t<key>managed</key>\n\t<integer>1</integer>\n</dict>\n"
    );
    let openstep = format!("{{ a = \"{esc}x\"; managed = 1; }}");
    let unrecognized = "not recognized as an XML plist";
    for body in [bare_dict, openstep] {
        let fx = Fixture::new("plist");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&target, &body).unwrap();
        let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
        let run_with = |flags: &[&str]| run(&[&["plist"][..], flags, &paths].concat());
        let refused = |flags: &[&str]| {
            let out = run_with(flags);
            assert_eq!(out.status.code(), Some(1), "{body:?} {flags:?}: {out:?}");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains(unrecognized), "{body:?} {flags:?}: {err}");
            assert!(out.stdout.is_empty(), "{body:?} {flags:?}: {out:?}");
            assert_eq!(fs::read_to_string(&target).unwrap(), body);
        };

        pdict(vec![("managed", pint(1))])
            .to_file_xml(&desired)
            .unwrap();
        for flags in [
            &["--check"][..],
            &[],
            &["--plist-format", "xml", "--check"],
            &["--plist-format", "xml"],
        ] {
            let out = run_with(flags);
            assert_eq!(out.status.code(), Some(0), "{body:?} {flags:?}: {out:?}");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                err.contains("the file already holds it, so it is kept as it is"),
                "the pass-through was silent: {err}"
            );
            assert_eq!(fs::read_to_string(&target).unwrap(), body);
        }
        refused(&["--stdout"]);
        refused(&["--stdout", "--check"]);

        pdict(vec![("managed", pint(2))])
            .to_file_xml(&desired)
            .unwrap();
        refused(&["--check"]);
        refused(&[]);
    }
}

#[test]
fn a_binary_target_forced_to_xml_is_refused_even_when_its_value_is_unchanged() {
    // Forcing XML over a binary target is a change of encoding, so the run writes
    // every byte anew although DESIRED changes nothing (issue #33).
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let esc = char::from(27u8);
    pdict(vec![
        ("a", plist::Value::String(format!("{esc}x"))),
        ("managed", pint(1)),
    ])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![("managed", pint(1))])
        .to_file_xml(&desired)
        .unwrap();
    let before = fs::read(&target).unwrap();
    for flags in [&["--check"][..], &[]] {
        let args = [
            &["plist", "--plist-format", "xml"][..],
            flags,
            &[target.to_str().unwrap(), desired.to_str().unwrap()],
        ]
        .concat();
        let err = stderr_of(&args);
        assert!(
            err.contains("The target is a binary plist"),
            "{flags:?}: {err}"
        );
        assert_eq!(fs::read(&target).unwrap(), before);
    }
}

#[test]
fn a_carriage_return_survives_an_xml_run_as_a_character_reference() {
    // XML 1.0 section 2.11 has a conforming parser normalize a *literal* CR to LF,
    // so the writer emits `&#13;` instead -- a character reference is exempt from
    // that normalization and reads back unchanged.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());

    pdict(vec![]).to_file_xml(&target).unwrap();
    pdict(vec![(
        "cr\rkey",
        plist::Value::String("line1\rline2".into()),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let bytes = std::fs::read(&target).unwrap();
    assert!(
        !bytes.contains(&b'\r'),
        "wrote a literal CR:\n{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        bytes.windows(5).filter(|w| w == b"&#13;").count(),
        2,
        "expected the key and the string to each carry one:\n{}",
        String::from_utf8_lossy(&bytes)
    );

    let expected = plist::Value::String("line1\rline2".into());
    let plist::Value::Dictionary(d) = read_plist(&target) else {
        panic!("expected a dictionary");
    };
    assert_eq!(d.get("cr\rkey").unwrap().clone(), expected);

    // The escape is a serialization detail, so re-applying is still a no-op.
    let again = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(again.status.success());
    assert_eq!(std::fs::read(&target).unwrap(), bytes);

    // Binary carries it unchanged, as it always did.
    let binary_target = fx.dir().join("binary.plist");
    pdict(vec![]).to_file_xml(&binary_target).unwrap();
    let out = run(&[
        "plist",
        "--plist-format",
        "binary",
        binary_target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let plist::Value::Dictionary(d) = read_plist(&binary_target) else {
        panic!("expected a dictionary");
    };
    assert_eq!(d.get("cr\rkey").unwrap().clone(), expected);
}

/// A *binary* plist nested `depth` deep. Building the `plist::Value` is a loop,
/// but writing and dropping it are recursive, so the test does that work on a
/// thread with a stack big enough for it -- the depth under test is config-graft's
/// to survive, not this helper's.
fn deep_binary(depth: usize) -> Vec<u8> {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            let mut value = pint(1);
            for _ in 0..depth {
                value = pdict(vec![("a", value)]);
            }
            let mut out = Vec::new();
            plist::to_writer_binary(&mut out, &value).unwrap();
            out
        })
        .unwrap()
        .join()
        .unwrap()
}

/// An XML plist nested `depth` deep, written as raw text so the depth costs the
/// test process no recursion of its own.
fn deep_xml(depth: usize) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n{}<integer>1</integer>{}\n</plist>\n",
        "<dict><key>a</key>".repeat(depth),
        "</dict>".repeat(depth)
    )
}

#[test]
fn a_plist_that_ends_early_or_is_malformed_says_so() {
    for text in [
        "hello",
        "<plist><dict><!bogus><key>a</key><integer>1</integer></dict></plist>",
    ] {
        let fx = Fixture::new("plist");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&target, text).unwrap();
        pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();
        let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(1));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("is not valid plist (ends early or is malformed)"),
            "{text:?}: {err}"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), text);
    }
}

#[test]
fn a_deeply_nested_xml_target_is_refused_not_aborted() {
    // plist's event readers are iterative, but a `plist::Value` *drops*
    // recursively and the codec walks it recursively, so a deep document aborts
    // the process unless the depth is capped before the tree is built.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let deep = deep_xml(50_000);
    fs::write(&target, &deep).unwrap();
    pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "aborted instead of refusing: {out:?}"
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("nests deeper than the 512 levels config-graft reads"),
        "got: {err}"
    );
    assert!(!err.contains("not valid plist"), "got: {err}");
    assert_eq!(fs::read_to_string(&target).unwrap(), deep);
}

#[test]
fn a_deeply_nested_binary_target_is_refused_not_aborted() {
    // Binary carries its nesting in object references rather than in bytes a scan
    // could count, so the guard has to read it the way the parser does.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let binary = deep_binary(5_000);
    fs::write(&target, &binary).unwrap();
    pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "aborted instead of refusing: {out:?}"
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("nests deeper than the 512 levels config-graft reads"),
        "got: {err}"
    );
    assert_eq!(fs::read(&target).unwrap(), binary);
}

#[test]
fn a_document_at_the_depth_cap_reconciles_end_to_end() {
    // The cap is only worth its number if a document sitting on it survives a
    // whole run -- three inputs, diffed, and written back as XML.
    let fx = Fixture::new("plist");
    let paths = [fx.target(), fx.desired(), fx.base()];
    for (path, leaf) in paths.iter().zip([1, 2, 1]) {
        fs::write(
            path,
            deep_xml(512).replace("<integer>1", &format!("<integer>{leaf}")),
        )
        .unwrap();
    }

    let out = run(&[
        "plist",
        "--diff",
        paths[0].to_str().unwrap(),
        paths[1].to_str().unwrap(),
        paths[2].to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "a document at the cap did not survive a run: {out:?}"
    );
    assert!(fs::read_to_string(&paths[0])
        .unwrap()
        .contains("<integer>2"));
}

#[test]
fn a_deeply_nested_desired_is_refused_not_aborted() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![("a", pint(1))]).to_file_xml(&target).unwrap();
    let before = fs::read(&target).unwrap();
    fs::write(&desired, deep_xml(50_000)).unwrap();

    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "aborted instead of refusing: {out:?}"
    );
    assert_eq!(fs::read(&target).unwrap(), before);
}

#[test]
fn a_refusal_quotes_a_key_holding_a_bracket() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let escape = char::from(0x1b_u8);
    pdict(vec![]).to_file_xml(&target).unwrap();
    pdict(vec![(
        "x",
        pdict(vec![("[b]", plist::Value::String(format!("a{escape}")))]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let err = stderr_of(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains(r#"x:"[b]""#), "got: {err}");
}

/// `value` serialized as an XML plist.
fn xml(value: plist::Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    value.to_writer_xml(&mut bytes).unwrap();
    bytes
}

/// `value` serialized as a binary plist.
fn binary(value: plist::Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    value.to_writer_binary(&mut bytes).unwrap();
    bytes
}

/// The float at `key` in a written plist, or each float of the array there, as
/// raw bits so the sign of a zero is compared rather than folded away by `==`.
fn real_bits(written: &[u8], key: &str) -> Vec<u64> {
    let value = plist::Value::from_reader(std::io::Cursor::new(written)).unwrap();
    let reals = match value.as_dictionary().unwrap().get(key).unwrap() {
        plist::Value::Array(items) => items.iter().map(|v| v.as_real().unwrap()).collect(),
        other => vec![other.as_real().unwrap()],
    };
    reals.into_iter().map(f64::to_bits).collect()
}

#[test]
fn a_declared_negative_zero_replaces_zero_plist() {
    let written = applies_then_settles(
        "plist",
        &xml(pdict(vec![
            ("z", plist::Value::Real(0.0)),
            ("app", plist::Value::Boolean(true)),
        ])),
        &xml(pdict(vec![("z", plist::Value::Real(-0.0))])),
        &[],
        "~ z: 0.0 => -0.0\n",
    );
    assert_eq!(real_bits(&written, "z"), [(-0.0f64).to_bits()]);
}

#[test]
fn a_declared_negative_zero_replaces_zero_in_a_binary_plist() {
    let written = applies_then_settles(
        "plist",
        &binary(pdict(vec![("z", plist::Value::Real(0.0))])),
        &binary(pdict(vec![("z", plist::Value::Real(-0.0))])),
        &[],
        "~ z: 0.0 => -0.0\n",
    );
    assert!(written.starts_with(b"bplist00"), "not written as binary");
    assert_eq!(real_bits(&written, "z"), [(-0.0f64).to_bits()]);
}

#[test]
fn zero_and_negative_zero_are_two_array_members_plist() {
    let written = applies_then_settles(
        "plist",
        &xml(pdict(vec![(
            "a",
            plist::Value::Array(vec![plist::Value::Real(0.0)]),
        )])),
        &xml(pdict(vec![(
            "a",
            plist::Value::Array(vec![plist::Value::Real(-0.0)]),
        )])),
        &[],
        "~ a: [0.0] => [0.0,-0.0]\n",
    );
    assert_eq!(
        real_bits(&written, "a"),
        [0.0f64.to_bits(), (-0.0f64).to_bits()]
    );
}

/// Stderr of a successful XML run over `target` and `desired` (and `base`, if any),
/// each written as binary so its sub-second dates survive until the run floors
/// them, with `flags` ahead of the paths. A run that floors nothing fails, since a
/// test about what the floor costs would then pass vacuously.
fn xml_run(
    name: &str,
    target: plist::Value,
    desired: plist::Value,
    base: Option<plist::Value>,
    flags: &[&str],
) -> String {
    let fx = Fixture::new("plist");
    let (target_path, desired_path, base_path) = (fx.target(), fx.desired(), fx.base());
    target.to_file_binary(&target_path).unwrap();
    desired.to_file_binary(&desired_path).unwrap();
    let mut args = vec!["plist", "--plist-format", "xml"];
    args.extend(flags);
    args.push(target_path.to_str().unwrap());
    args.push(desired_path.to_str().unwrap());
    if let Some(base) = base {
        base.to_file_binary(&base_path).unwrap();
        args.push(base_path.to_str().unwrap());
    }
    let out = run(&args);
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{name} failed the run:\n{err}");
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
fn a_collapse_inside_an_array_of_dicts_warns() {
    // What `defaults export` produces most often (issue #37): the dates sit one
    // level inside the array, so the elements membership is a set over are the
    // dicts. Both floor to the same dict, and DESIRED's is the other survivor.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![(
        "k",
        plist::Value::Array(vec![
            pdict(vec![("d", instant(1_000_000, 300_000_000))]),
            pdict(vec![("d", instant(1_000_000, 700_000_000))]),
        ]),
    )])
    .to_file_binary(&target)
    .unwrap();
    pdict(vec![(
        "k",
        plist::Value::Array(vec![pdict(vec![("z", pint(1))])]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        collapses(&err),
        [format!(
            "config-graft: warning: array `k` held 2 values that normalizing made \
             identical, and membership is a set, so only 1 survived; {FLOOR}"
        )],
        "stderr was: {err}"
    );
    // The value warning names the element the date is in: `k` is an array, so there
    // is no `k:d`.
    assert!(err.contains("`k[0]:d` in TARGET: "), "stderr was: {err}");
    assert!(err.contains("`k[1]:d` in TARGET: "), "stderr was: {err}");
    assert!(!err.contains("`k:d`"), "stderr was: {err}");

    let plist::Value::Dictionary(d) = read_plist(&target) else {
        panic!("expected a dictionary");
    };
    let plist::Value::Array(kept) = d.get("k").unwrap().clone() else {
        panic!("expected an array");
    };
    assert_eq!(kept.len(), 2, "got: {kept:?}");
}

#[test]
fn a_refusal_inside_an_array_names_the_element() {
    // An array element has no key of its own, so naming the array alone would point
    // at a value that is not a string.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![]).to_file_xml(&target).unwrap();
    pdict(vec![(
        "keys",
        plist::Value::Array(vec![
            plist::Value::String("fine".into()),
            plist::Value::String("\u{1b}Window".into()),
        ]),
    )])
    .to_file_binary(&desired)
    .unwrap();

    let err = stderr_of(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("`keys[1]`"), "got: {err}");
    assert!(err.contains("U+001B"), "got: {err}");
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
    let err = xml_run(
        "shifted",
        pdict(vec![("arr", shifted)]),
        pdict(vec![("arr", unrelated)]),
        Some(pdict(vec![("arr", array(vec![array(vec![pint(1)])]))])),
        &[],
    );
    assert_eq!(collapses(&err), Vec::<&str>::new(), "stderr was: {err}");

    // TARGET's and DESIRED's first elements are unrelated, so the one collapse is
    // the outer array's: the two elements became one.
    let err = xml_run(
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
    let err = xml_run(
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
    let err = xml_run(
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
fn a_collapse_under_a_merge_key_is_judged_by_the_key() {
    let fraction = |nanos| instant(1_000_000, nanos);
    let records = |records| pdict(vec![("l", plist::Value::Array(records))]);
    let record = |id, field: &str| pdict(vec![("id", id), (field, pint(1))]);
    let keyed_collapse = |distinct| {
        format!(
            "config-graft: warning: array `l` held {distinct} keys that normalizing made \
             [id={FLOORED}], and records sharing a key are merged, so only 1 survived; \
             {FLOOR}"
        )
    };
    let merge_key = ["--merge-key", "id"];

    // Two records whose keys floor together are merged into one, so the second
    // record's other fields are gone -- a collapse, not a key the file held twice.
    let err = xml_run(
        "one-side",
        records(vec![
            record(fraction(300_000_000), "a"),
            record(fraction(700_000_000), "b"),
        ]),
        records(vec![record(instant(5, 0), "c")]),
        None,
        &merge_key,
    );
    assert_eq!(collapses(&err), [keyed_collapse(2)], "stderr was: {err}");
    assert_eq!(repeats(&err), Vec::<&str>::new(), "stderr was: {err}");

    // The same when the two keys came one from each input, which the merge then
    // matches as one record.
    let err = xml_run(
        "both-sides",
        records(vec![record(fraction(300_000_000), "a")]),
        records(vec![record(fraction(700_000_000), "b")]),
        None,
        &merge_key,
    );
    assert_eq!(collapses(&err), [keyed_collapse(2)], "stderr was: {err}");

    // A key the file really held twice is still a repeat, and nothing collapsed.
    let err = xml_run(
        "repeated",
        records(vec![
            record(fraction(300_000_000), "a"),
            record(fraction(300_000_000), "b"),
        ]),
        records(vec![record(instant(5, 0), "c")]),
        None,
        &merge_key,
    );
    assert_eq!(
        repeats(&err),
        [format!(
            "config-graft: warning: array `l` in TARGET holds [id={FLOORED}] 2 times; \
             array membership is a set, so one is in the result"
        )],
        "stderr was: {err}"
    );
    assert_eq!(collapses(&err), Vec::<&str>::new(), "stderr was: {err}");

    // With more than one candidate field, a repeat counts only records keyed by the
    // same field: `[name="a"]` is not a third `[id="a"]`. A floored date elsewhere
    // in the file is what makes the run check the count at all.
    let string = |text: &str| plist::Value::String(text.into());
    let err = xml_run(
        "two-fields",
        pdict(vec![
            (
                "l",
                plist::Value::Array(vec![
                    pdict(vec![("id", string("a"))]),
                    pdict(vec![("id", string("a"))]),
                    pdict(vec![("name", string("a"))]),
                ]),
            ),
            ("when", fraction(300_000_000)),
        ]),
        records(vec![pdict(vec![("id", string("z"))])]),
        None,
        &["--merge-key", "id,name"],
    );
    assert_eq!(
        repeats(&err),
        [
            "config-graft: warning: array `l` in TARGET holds [id=\"a\"] 2 times; array \
             membership is a set, so one is in the result"
        ],
        "stderr was: {err}"
    );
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
    let err = xml_run(
        "across",
        servers(vec![fraction(200_000_000)]),
        servers(vec![fraction(700_000_000)]),
        None,
        &merge_key,
    );
    assert_eq!(collapses(&err), [at_tags.as_str()], "stderr was: {err}");

    // Two instants on one side: a collapse, not a repeat the file held.
    let err = xml_run(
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
    let err = xml_run(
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
    let err = xml_run(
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
fn diff_shows_a_non_finite_real_as_inf_or_nan() {
    let written = applies_then_settles(
        "plist",
        &binary(pdict(vec![
            ("up", plist::Value::Real(1.0)),
            ("down", plist::Value::Real(1.0)),
            ("odd", plist::Value::Real(1.0)),
        ])),
        &binary(pdict(vec![
            ("up", plist::Value::Real(f64::INFINITY)),
            ("down", plist::Value::Real(f64::NEG_INFINITY)),
            ("odd", plist::Value::Real(f64::NAN)),
        ])),
        &[],
        "~ down: 1.0 => -inf\n~ odd: 1.0 => nan\n~ up: 1.0 => inf\n",
    );
    assert_eq!(real_bits(&written, "up"), [f64::INFINITY.to_bits()]);
    assert_eq!(real_bits(&written, "down"), [f64::NEG_INFINITY.to_bits()]);
    assert!(f64::from_bits(real_bits(&written, "odd")[0]).is_nan());
}

#[test]
fn diff_shows_a_non_finite_real_as_inf_or_nan_in_an_xml_plist() {
    let written = applies_then_settles(
        "plist",
        &xml(pdict(vec![
            ("up", plist::Value::Real(1.0)),
            ("odd", plist::Value::Real(1.0)),
        ])),
        &xml(pdict(vec![
            ("up", plist::Value::Real(f64::INFINITY)),
            ("odd", plist::Value::Real(f64::NAN)),
        ])),
        &[],
        "~ odd: 1.0 => nan\n~ up: 1.0 => inf\n",
    );
    assert!(written.starts_with(b"<?xml"), "not written as XML");
    assert_eq!(real_bits(&written, "up"), [f64::INFINITY.to_bits()]);
    assert!(f64::from_bits(real_bits(&written, "odd")[0]).is_nan());
}

#[test]
fn diff_shows_an_empty_dict_added() {
    applies_then_settles(
        "plist",
        &xml(pdict(vec![("app", plist::Value::Boolean(true))])),
        &xml(pdict(vec![("a", pdict(vec![("b", pdict(vec![]))]))])),
        &[],
        "+ a:b = {}\n",
    );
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
    let err = xml_run(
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

#[test]
fn an_unused_merge_key_scope_is_named_with_the_plist_separator() {
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![("a", pint(1))]).to_file_xml(&target).unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();
    let out = run(&[
        "plist",
        "--merge-key",
        "x:y=id",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "config-graft: warning: --merge-key scope `x:y` names no array in TARGET, \
         DESIRED or BASE, so it applies to nothing; a key a warning shows quoted \
         (`x:\"[b]\"`) is written unquoted in a scope (`x:[b]`), and inside a keyed \
         record a scope starts at the record\n"
    );
}

/// `{"a": 1}` as a binary plist laid out unlike the `plist` crate's writer, which
/// config-graft writes with: the integer takes two bytes where one would do.
fn binary_with_a_wide_integer() -> Vec<u8> {
    let mut bytes = b"bplist00".to_vec();
    bytes.extend([0xd1, 0x01, 0x02]); // object 0: a dictionary of one entry
    bytes.extend([0x51, b'a']); // object 1: the key "a"
    bytes.extend([0x11, 0x00, 0x01]); // object 2: the integer 1, in two bytes
    bytes.extend([8, 11, 13]); // the offset table
    bytes.extend([0; 6]);
    bytes.extend([1, 1]); // one-byte offsets and references
    bytes.extend(3u64.to_be_bytes()); // objects
    bytes.extend(0u64.to_be_bytes()); // the root
    bytes.extend(16u64.to_be_bytes()); // where the offset table starts
    bytes
}

#[test]
fn a_target_already_holding_the_result_is_left_in_its_own_layout() {
    // Neither file is in the layout config-graft writes: the binary one spends two
    // bytes on an integer, and the XML one has no trailing newline.
    let binary_target = binary_with_a_wide_integer();
    assert_eq!(
        plist::Value::from_reader(std::io::Cursor::new(&binary_target)).unwrap(),
        pdict(vec![("a", pint(1))])
    );
    for (target_bytes, encoding) in [
        (binary_target, "binary"),
        (xml(pdict(vec![("a", pint(1))])), "xml"),
    ] {
        let fx = Fixture::new("plist");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&target, &target_bytes).unwrap();
        pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();
        let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
        let run_with = |flags: &[&str]| run(&[&["plist"][..], flags, &paths].concat());

        for flags in [&[][..], &["--plist-format", encoding]] {
            let check = run_with(&[&["--check", "--diff"][..], flags].concat());
            assert_eq!(
                check.status.code(),
                Some(0),
                "{encoding} {flags:?}: {check:?}"
            );
            assert!(check.stdout.is_empty(), "{encoding} {flags:?}: {check:?}");
            assert!(run_with(flags).status.success());
            assert_eq!(
                fs::read(&target).unwrap(),
                target_bytes,
                "{encoding} {flags:?}"
            );
        }
    }
}

#[test]
fn a_target_in_neither_encoding_is_rewritten_only_when_its_value_changes() {
    // The `plist` reader parses OpenStep text, which is neither XML nor binary.
    let openstep = "{ a = 1; }";
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, openstep).unwrap();
    pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
    let run_with = |flags: &[&str]| run(&[&["plist"][..], flags, &paths].concat());

    for flags in [
        &["--check"][..],
        &["--plist-format", "xml", "--check"],
        &["--plist-format", "binary", "--check"],
        &[],
    ] {
        let out = run_with(flags);
        assert_eq!(out.status.code(), Some(0), "{flags:?}: {out:?}");
        assert_eq!(fs::read_to_string(&target).unwrap(), openstep, "{flags:?}");
    }

    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();
    assert!(run_with(&[]).status.success());
    assert!(fs::read(&target).unwrap().starts_with(b"<?xml"));
    assert_eq!(read_plist(&target), pdict(vec![("a", pint(2))]));
}

#[test]
fn forcing_the_other_encoding_is_a_change_even_for_an_equal_value() {
    for (target_bytes, forced, magic) in [
        (binary_with_a_wide_integer(), "xml", &b"<?xml"[..]),
        (xml(pdict(vec![("a", pint(1))])), "binary", &b"bplist00"[..]),
    ] {
        let fx = Fixture::new("plist");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&target, &target_bytes).unwrap();
        pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();
        let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
        let run_with = |flags: &[&str]| {
            run(&[&["plist", "--plist-format", forced][..], flags, &paths].concat())
        };

        assert_eq!(run_with(&["--check"]).status.code(), Some(3), "{forced}");
        assert!(run_with(&[]).status.success());
        let written = fs::read(&target).unwrap();
        assert!(written.starts_with(magic), "{forced}");
        assert_eq!(read_plist(&target), pdict(vec![("a", pint(1))]));
        assert_eq!(run_with(&["--check"]).status.code(), Some(0), "{forced}");
    }
}

#[test]
fn a_date_an_xml_run_floors_is_a_change_to_the_value() {
    // The `plist` crate writes an XML date with its fraction, so this target holds
    // a value an XML run cannot keep; flooring it changes the value on disk.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    pdict(vec![("when", fractional_date()), ("a", pint(1))])
        .to_file_xml(&target)
        .unwrap();
    pdict(vec![("a", pint(1))]).to_file_xml(&desired).unwrap();
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
    let run_with = |flags: &[&str]| run(&[&["plist"][..], flags, &paths].concat());

    let check = run_with(&["--check", "--diff"]);
    assert_eq!(check.status.code(), Some(3), "{check:?}");
    assert_eq!(
        String::from_utf8_lossy(&check.stdout),
        "~ when: <date 1970-01-12T13:46:40.5Z> => <date 1970-01-12T13:46:40Z>\n"
    );
    assert!(run_with(&[]).status.success());
    assert!(fs::read_to_string(&target)
        .unwrap()
        .contains("<date>1970-01-12T13:46:40Z</date>"));
    assert_eq!(run_with(&["--check"]).status.code(), Some(0));
}

/// A binary plist `{"a": ...}` whose `...` is `levels` arrays, each one object
/// that refers `fan` times to the next, the last referring `fan` times to `leaf`,
/// the bytes of one object: it expands to `fan` to the power `levels` copies of
/// `leaf`, from a file the size of its parts.
fn shared_levels(levels: usize, fan: u8, leaf: &[u8]) -> Vec<u8> {
    assert!(
        fan < 15 && levels + 3 < 256,
        "short lengths and one-byte refs only"
    );
    let mut bytes = b"bplist00".to_vec();
    let mut offsets = vec![bytes.len()];
    bytes.extend([0xd1, 1, 2]); // object 0: {object 1: object 2}
    offsets.push(bytes.len());
    bytes.extend([0x51, b'a']);
    for level in 0..levels {
        offsets.push(bytes.len());
        bytes.push(0xa0 | fan);
        bytes.extend(std::iter::repeat_n(level as u8 + 3, fan.into()));
    }
    offsets.push(bytes.len());
    bytes.extend(leaf);
    let table_at = bytes.len() as u64;
    for offset in &offsets {
        bytes.extend((*offset as u32).to_be_bytes());
    }
    bytes.extend([0; 6]);
    bytes.extend([4, 1]); // four-byte offsets, one-byte references
    bytes.extend((offsets.len() as u64).to_be_bytes());
    bytes.extend(0u64.to_be_bytes());
    bytes.extend(table_at.to_be_bytes());
    bytes
}

/// A binary plist data object holding `len` zero bytes.
fn data_object(len: u16) -> Vec<u8> {
    let mut object = vec![0x4f, 0x11];
    object.extend(len.to_be_bytes());
    object.resize(object.len() + usize::from(len), 0);
    object
}

#[test]
fn a_binary_plist_that_shares_its_way_past_the_limit_is_refused() {
    let x = [0x51, b'x'];
    // Ten copies per level: 11,111 values is a file like any other.
    let modest = shared_levels(4, 10, &x);
    let value = plist::Value::from_reader(std::io::Cursor::new(&modest)).unwrap();
    assert_eq!(
        value.as_dictionary().unwrap()["a"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    for (name, target_bytes) in [
        // 1.1 million values from a file of 149 bytes.
        ("values", shared_levels(6, 10, &x)),
        // Ten thousand copies of 30 KB of data.
        ("data", shared_levels(4, 10, &data_object(30_000))),
    ] {
        let fx = Fixture::new("plist");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&target, &target_bytes).unwrap();
        pdict(vec![("b", pint(1))]).to_file_xml(&desired).unwrap();

        let started = std::time::Instant::now();
        let err = stderr_of(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
        assert!(
            started.elapsed().as_secs() < 10,
            "{name}: the refusal took that long"
        );
        assert_eq!(
            err,
            format!(
                "config-graft: {} exists but expands past the 256 MiB config-graft reads \
                 once each value it shares is copied into every place that uses it; \
                 refusing to treat it as empty, which would replace it with DESIRED. Fix \
                 or remove the file.\n",
                target.display()
            ),
            "{name}"
        );
        assert_eq!(fs::read(&target).unwrap(), target_bytes, "{name}");
    }

    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, &modest).unwrap();
    pdict(vec![("b", pint(1))]).to_file_xml(&desired).unwrap();
    let out = run(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn a_binary_plist_that_refers_to_itself_is_still_refused_as_malformed() {
    // Object 2 is an array whose one element is object 2.
    let mut cycle = shared_levels(1, 1, &[0x08]);
    let array_at = cycle.iter().position(|&b| b == 0xa1).unwrap();
    cycle[array_at + 1] = 2;
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, &cycle).unwrap();
    pdict(vec![("b", pint(1))]).to_file_xml(&desired).unwrap();

    let err = stderr_of(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("is not valid plist"), "{err}");
}

#[test]
fn an_xml_plist_cut_off_before_its_closing_tag_is_refused_and_not_used_as_base() {
    let fx = Fixture::new("plist");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    pdict(vec![("app", pint(1))]).to_file_xml(&target).unwrap();
    let whole = fs::read_to_string(&target).unwrap();
    let cut = whole
        .trim_end()
        .strip_suffix("</plist>")
        .unwrap()
        .to_owned();
    fs::write(&target, &cut).unwrap();
    pdict(vec![("managed", pint(2))])
        .to_file_xml(&desired)
        .unwrap();

    let err = stderr_of(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("`</plist>`"), "got: {err}");
    assert_eq!(fs::read_to_string(&target).unwrap(), cut);

    fs::remove_file(&target).unwrap();
    fs::write(&desired, &cut).unwrap();
    let err = stderr_of(&["plist", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("DESIRED"), "got: {err}");
    assert!(!target.exists());

    fs::write(&target, &whole).unwrap();
    fs::write(&desired, &whole).unwrap();
    fs::write(&base, &cut).unwrap();
    let out = run(&[
        "plist",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "got: {err}");
    assert!(err.contains("BASE cannot be used"), "got: {err}");
    assert!(err.contains("`</plist>`"), "got: {err}");
}

#[test]
fn a_uid_in_an_xml_run_is_refused_naming_its_key_and_the_remedy() {
    // NSKeyedArchiver data carries UIDs, which only a binary plist can spell; an
    // absent TARGET is written as XML by default, so a first apply meets this.
    let fx = Fixture::new("plist");
    let (target, desired) = (fx.target(), fx.desired());
    let archived = pdict(vec![(
        "archive",
        pdict(vec![("root", plist::Value::Uid(plist::Uid::new(5)))]),
    )]);
    archived.to_file_binary(&desired).unwrap();
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];

    for flags in [&[][..], &["--check"]] {
        let err = stderr_of(&[&["plist"][..], flags, &paths].concat());
        assert_eq!(
            err,
            "config-graft: `archive:root` holds a UID, which an XML plist cannot \
             represent, so this run cannot write XML; pass --plist-format binary (or \
             set `binary = true`) to keep it\n",
            "{flags:?}"
        );
        assert!(!target.exists(), "{flags:?}");
    }

    let out = run(&[&["plist", "--plist-format", "binary"][..], &paths].concat());
    assert!(out.status.success(), "{out:?}");
    assert_eq!(read_plist(&target), archived);
}

/// An unusable BASE is reported as it is read, before the warnings about what
/// normalization rewrote in TARGET, which come once the reconcile has run.
#[test]
fn an_unusable_base_is_reported_before_what_normalization_rewrote() {
    let fx = Fixture::new("plist");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    pdict(vec![("SULastCheckTime", fractional_date()), ("a", pint(1))])
        .to_file_binary(&target)
        .unwrap();
    pdict(vec![("a", pint(2))]).to_file_xml(&desired).unwrap();
    fs::write(&base, "{ not valid").unwrap();

    let out = run(&[
        "plist",
        "--plist-format",
        "xml",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);

    assert!(out.status.success(), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(lines.len(), 2, "{err}");
    assert!(
        lines[0].starts_with("config-graft: warning: BASE cannot be used"),
        "{err}"
    );
    assert!(
        lines[1].starts_with("config-graft: warning: `SULastCheckTime` in TARGET:"),
        "{err}"
    );
}
