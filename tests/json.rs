//! JSON CLI integration tests.

use std::fs;
use std::process::Command;

mod common;
use common::{applies_then_settles, run, stderr_of, Fixture, BIN};

#[test]
fn an_object_desired_declares_empty_survives_the_prune_and_rerun_is_clean() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target, r#"{"a":{"b":1},"app":true}"#).unwrap();
    fs::write(&desired, r#"{"a":{}}"#).unwrap();
    fs::write(&base, r#"{"a":{"b":1}}"#).unwrap();
    let paths = [
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];

    let out = run(&[&["json"], &paths[..]].concat());
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let first = fs::read_to_string(&target).unwrap();
    assert_eq!(first, "{\n  \"a\": {},\n  \"app\": true\n}\n");

    fs::copy(&desired, &base).unwrap();
    let out = run(&[&["json", "--check"], &paths[..]].concat());
    assert_eq!(
        out.status.code(),
        Some(0),
        "the declared `{{}}` is not re-added"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), first);
}

#[test]
fn a_nested_object_desired_declares_empty_survives_the_prune() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target, r#"{"a":{"b":{"c":1},"d":{"e":2}},"app":true}"#).unwrap();
    fs::write(&desired, r#"{"a":{"b":{}}}"#).unwrap();
    fs::write(&base, r#"{"a":{"b":{"c":1},"d":{"e":2}}}"#).unwrap();

    let out = run(&[
        "json",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "{\n  \"a\": {\n    \"b\": {}\n  },\n  \"app\": true\n}\n"
    );
}

#[test]
fn an_object_the_app_already_emptied_survives_the_prune() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target, r#"{"a":{},"p":{"c":{"x":1},"d":{}},"app":true}"#).unwrap();
    fs::write(&desired, "{}").unwrap();
    fs::write(&base, r#"{"a":{"b":1},"p":{"c":{"x":1},"d":{"y":1}}}"#).unwrap();

    let out = run(&[
        "json",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "{\n  \"a\": {},\n  \"p\": {\n    \"d\": {}\n  },\n  \"app\": true\n}\n"
    );
}

#[test]
fn merge_conflict_warns_on_stderr_without_failing() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    // TARGET and DESIRED reorder the same elements oppositely -> a contradiction
    // the tie-break must resolve.
    fs::write(&target, r#"{"l":["x","y"]}"#).unwrap();
    fs::write(&desired, r#"{"l":["y","x"]}"#).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success()); // conflicts warn but don't change the exit code
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "config-graft: warning: array `l` had a contradictory reorder of [\"x\", \"y\"] \
         between TARGET and DESIRED; resolved deterministically (TARGET order preferred)\n"
    );
    // and a deterministic result is still written
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(v, serde_json::json!({"l":["x","y"]}));
}

#[test]
fn clean_merge_does_not_warn() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"l":["a","b"]}"#).unwrap();
    fs::write(&desired, r#"{"l":["a","b","c"]}"#).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert!(out.stderr.is_empty(), "unexpected stderr");
}

#[test]
fn merge_key_nested_conflict_warns_with_element_selector() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    // The `web` record (keyed by name) has a `tags` array reordered oppositely on
    // each side -> a conflict inside the record; the warning locates down to it.
    fs::write(&target, r#"{"servers":[{"name":"web","tags":["x","y"]}]}"#).unwrap();
    fs::write(&desired, r#"{"servers":[{"name":"web","tags":["y","x"]}]}"#).unwrap();

    let out = run(&[
        "json",
        "--merge-key",
        "name",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success()); // conflicts warn but don't change the exit code
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("contradictory reorder"), "stderr was: {err}");
    assert!(
        err.contains(r#"servers[name="web"].tags"#),
        "stderr was: {err}"
    );
}

#[test]
fn merge_key_scoped_to_object_key() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    // `servers=name` scopes keying to the `servers` array.
    fs::write(&target, r#"{"servers":[{"name":"web","up":true}]}"#).unwrap();
    fs::write(&desired, r#"{"servers":[{"name":"web","port":80}]}"#).unwrap();
    fs::write(&base, r#"{"servers":[{"name":"web"}]}"#).unwrap();

    let out = run(&[
        "json",
        "--merge-key",
        "servers=name",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"servers":[{"name":"web","up":true,"port":80}]})
    );
}

#[test]
fn merge_key_scoped_to_a_dotted_path() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    // `items` appears at the root and under `a`. `a.items=id` keys only the nested
    // one (its record merges in place); the root `items` stays value-matched, so
    // the changed record becomes delete+insert (two entries).
    fs::write(
        &target,
        r#"{"items":[{"id":1,"x":"old"}],"a":{"items":[{"id":1,"x":"old"}]}}"#,
    )
    .unwrap();
    fs::write(
        &desired,
        r#"{"items":[{"id":1,"x":"new"}],"a":{"items":[{"id":1,"x":"new"}]}}"#,
    )
    .unwrap();

    let out = run(&[
        "json",
        "--merge-key",
        "a.items=id",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(
        v,
        serde_json::json!({
            "items":[{"id":1,"x":"old"},{"id":1,"x":"new"}],
            "a":{"items":[{"id":1,"x":"new"}]}
        })
    );
}

#[test]
fn empty_desired_with_base_prunes_managed_keys_and_keeps_the_rest() {
    // The contract the Nix modules' prune of a removed entry leans on: the target
    // is reconciled against an empty DESIRED with the entry's last snapshot as
    // BASE. Every key still equal to BASE goes, and a key the app added, or edited
    // away from BASE, stays. A file left with no keys is emptied, not deleted.
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let base_text = r#"{"managed":1,"managedEdited":5,"t":{"x":1}}"#;
    fs::write(&base, base_text).unwrap();
    fs::write(
        &target,
        r#"{"managed":1,"managedEdited":9,"t":{"x":1,"app":2},"user":2}"#,
    )
    .unwrap();
    fs::write(&desired, "{}").unwrap();
    let args = [
        "json",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];

    assert!(run(&args).status.success());
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"managedEdited":9,"t":{"app":2},"user":2})
    );

    fs::write(&target, base_text).unwrap();
    assert!(run(&args).status.success());
    assert_eq!(fs::read_to_string(&target).unwrap(), "{}\n");
}

#[test]
fn empty_desired_creates_a_missing_target() {
    // Characterization, not an endorsement: a missing TARGET is a first apply
    // (SPEC section 7), so even an empty DESIRED writes the empty document,
    // creating the file and its parent directories. This is why the Nix modules'
    // prune of a removed entry skips a target that is gone: dropping an entry
    // after deleting its file must not put the file back. If the engine ever stops
    // creating the file, update this test; the module's guard then becomes
    // redundant but harmless.
    let fx = Fixture::new("json");
    let target = fx.dir().join("gone/config.json");
    let desired = fx.desired();
    let base = fx.base();
    fs::write(&desired, "{}").unwrap();
    fs::write(&base, r#"{"managed":1}"#).unwrap();

    let out = run(&[
        "json",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert_eq!(fs::read_to_string(&target).unwrap(), "{}\n");
}

#[test]
fn base_given_both_ways_is_a_usage_error() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let other = fx.dir().join("other.json");
    fs::write(&target, r#"{"a":1,"b":2}"#).unwrap();
    fs::write(&desired, r#"{"a":1}"#).unwrap();
    fs::write(&base, r#"{"a":1,"b":2}"#).unwrap();
    fs::write(&other, r#"{"a":1}"#).unwrap();
    let before = fs::read(&target).unwrap();

    // An empty value counts as given here too, though it means "no BASE" alone.
    let (base, other) = (base.to_str().unwrap(), other.to_str().unwrap());
    for (flagged, positional) in [(base, other), (base, ""), ("", other)] {
        let out = run(&[
            "json",
            "--base",
            flagged,
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
            positional,
        ]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{flagged:?} + {positional:?}: {err}"
        );
        assert!(
            err.contains("'--base <PATH>' cannot be used with"),
            "{flagged:?} + {positional:?}: {err}"
        );
        assert_eq!(fs::read(&target).unwrap(), before);
    }
}

#[test]
fn a_non_utf8_base_path_is_accepted_like_target() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    let base = fx.dir().join(OsStr::from_bytes(b"base-\xff.json"));
    fs::write(&desired, r#"{"a":1}"#).unwrap();
    // A filesystem that refuses a name that is not UTF-8 (APFS, ZFS with utf8only=on)
    // says EILSEQ: the BASE then stays absent and only its acceptance is checked.
    // Where the name is taken, the BASE must also be read.
    let base_written = match fs::write(&base, r#"{"a":1,"b":2}"#) {
        Ok(()) => true,
        Err(e) if e.raw_os_error() == Some(libc::EILSEQ) => false,
        Err(e) => panic!("could not create the non-UTF-8 BASE: {e}"),
    };
    let want = if base_written {
        serde_json::json!({"a":1})
    } else {
        serde_json::json!({"a":1,"b":2})
    };

    let json = OsStr::new("json");
    let positional = [
        json,
        target.as_os_str(),
        desired.as_os_str(),
        base.as_os_str(),
    ];
    let flagged = [
        json,
        OsStr::new("--base"),
        base.as_os_str(),
        target.as_os_str(),
        desired.as_os_str(),
    ];
    for args in [&positional[..], &flagged[..]] {
        fs::write(&target, r#"{"a":1,"b":2}"#).unwrap();
        let out = Command::new(BIN).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(v, want, "{args:?}");
    }
}

#[test]
fn keeps_target_key_order_and_appends_new_keys() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"c":1,"b":{"z":1,"y":2}}"#).unwrap();
    fs::write(&desired, r#"{"b":{"x":3,"w":4},"q":5,"a":2}"#).unwrap();

    let out = run(&[
        "json",
        "--stdout",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "{\n  \"c\": 1,\n  \"b\": {\n    \"z\": 1,\n    \"y\": 2,\n    \"x\": 3,\n    \"w\": 4\n  },\n  \"q\": 5,\n  \"a\": 2\n}\n"
    );
}

#[test]
fn indent_tab_is_honored() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "{}").unwrap();
    fs::write(&desired, r#"{"a":1}"#).unwrap();

    let out = run(&[
        "json",
        "--indent",
        "tab",
        "--stdout",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "{\n\t\"a\": 1\n}\n");
}

#[test]
fn diff_labels_empty_string_key_unambiguously() {
    // `{"": 1}` is a legitimate JSON object with an empty-named key. Its diff label
    // must be a quoted empty string (`""`), never a bare separator (`.`), which would
    // be indistinguishable from a directory tree's own-attributes line.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "{}").unwrap();
    fs::write(&desired, r#"{"":1}"#).unwrap();

    let out = run(&[
        "json",
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    let diff = String::from_utf8(out.stdout).unwrap();
    assert!(diff.contains(r#"+ "" = 1"#), "{diff}");
    // Never a bare-separator label that reads as a directory line.
    assert!(!diff.contains("+ . = 1"), "{diff}");
}

#[test]
fn diff_orders_by_path_components_not_rendered_string() {
    // A top-level key that contains the separator (`a.b`, shown quoted) and a nested
    // path (`a` -> `z`); diff ordering must be by path *segments* so it's
    // deterministic and independent of the rendered form. Sorting the rendered
    // strings would put `"a.b"` first (`"` sorts before `a`); segment order
    // `["a","z"] < ["a.b"]` puts the nested leaf first.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "{}").unwrap();
    fs::write(&desired, r#"{"a":{"z":1},"a.b":2}"#).unwrap();

    let out = run(&[
        "json",
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    let diff = String::from_utf8(out.stdout).unwrap();
    let az = diff.find("+ a.z = 1").expect("a.z line present");
    let ab = diff.find(r#"+ "a.b" = 2"#).expect("a.b line present");
    assert!(az < ab, "expected a.z before a.b:\n{diff}");
}

#[test]
fn a_privileged_rewrite_keeps_the_owner() {
    use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"a":1}"#).unwrap();
    fs::write(&desired, r#"{"b":2}"#).unwrap();
    if fs::metadata(&target).unwrap().uid() != 0 {
        eprintln!("skipping a_privileged_rewrite_keeps_the_owner: not running as root");
        return;
    }
    chown(&target, Some(1), Some(1)).unwrap();
    // Root hands the file back, so the rewrite is in place and keeps setuid too.
    fs::set_permissions(&target, fs::Permissions::from_mode(0o4640)).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        fs::read_to_string(&target).unwrap().contains("\"b\""),
        "nothing written"
    );
    let written = fs::metadata(&target).unwrap();
    assert_eq!((written.uid(), written.gid()), (1, 1));
    assert_eq!(written.permissions().mode() & 0o7777, 0o4640);
}

#[test]
fn a_rewrite_keeps_what_an_in_place_write_would_and_says_what_it_drops() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    let mode_of = || fs::metadata(&target).unwrap().permissions().mode() & 0o7777;
    fs::write(&target, "{\n  \"b\": 2\n}\n").unwrap();
    fs::write(&desired, r#"{"b":2}"#).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o1755)).unwrap();
    assert_eq!(
        mode_of(),
        0o1755,
        "the sticky bit did not stick on the scratch file"
    );

    let reconcile = || run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    let unchanged = reconcile();
    assert!(unchanged.status.success());
    assert_eq!(
        mode_of(),
        0o1755,
        "a run with nothing to write touched the mode"
    );
    assert!(
        unchanged.stderr.is_empty(),
        "warned without writing: {}",
        String::from_utf8_lossy(&unchanged.stderr)
    );

    fs::write(&desired, r#"{"b":3}"#).unwrap();
    let check = run(&[
        "json",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(check.status.code(), Some(3));
    assert!(check.stderr.is_empty(), "`--check` warned without writing");
    assert_eq!(mode_of(), 0o1755, "`--check` touched the mode");

    let rewritten = reconcile();
    assert!(rewritten.status.success());
    assert_eq!(mode_of(), 0o1755, "a rewrite dropped the sticky bit");
    assert!(
        rewritten.stderr.is_empty(),
        "warned with nothing dropped: {}",
        String::from_utf8_lossy(&rewritten.stderr)
    );

    if !common::set_setuid_mode(&target, 0o4640) {
        return;
    }
    fs::write(&desired, r#"{"b":4}"#).unwrap();
    let rewritten = reconcile();
    assert!(rewritten.status.success());
    assert_eq!(mode_of(), 0o640);
    assert_eq!(
        String::from_utf8_lossy(&rewritten.stderr).trim_end(),
        format!(
            "config-graft: warning: `{}` had mode 04640; the rewrite cleared setuid, as \
             an in-place write by this user would on this platform, so it is now 0640",
            target.display()
        )
    );
}

#[test]
fn writes_to_bare_filename_in_cwd() {
    // TARGET has no directory component -> write_atomic falls back to ".".
    let fx = Fixture::new("json");
    let desired = fx.desired();
    fs::write(&desired, r#"{"a":1}"#).unwrap();

    let out = Command::new(BIN)
        .current_dir(fx.dir())
        .args(["json", "config.json", desired.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());

    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(fx.dir().join("config.json")).unwrap()).unwrap();
    assert_eq!(v, serde_json::json!({"a":1}));
}

#[test]
fn invalid_indent_is_usage_error() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "{}").unwrap();

    let out = run(&[
        "json",
        "--indent",
        "wat",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(2)); // clap rejects at parse time
}

#[test]
fn errors_when_target_directory_is_unwritable() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new("json");
    let ro = fx.dir().join("ro");
    fs::create_dir(&ro).unwrap();
    let desired = fx.desired();
    fs::write(&desired, r#"{"a":1}"#).unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap(); // no write

    let target = ro.join("config.json");
    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);

    // Restore perms so the tempdir can be cleaned up.
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn a_control_character_in_a_parse_error_is_escaped() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "{\"a\": \u{1b}[31m}").unwrap();
    let err = stderr_of(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        err.contains("unexpected character `\\u{1b}`"),
        "got: {err:?}"
    );
    assert!(!err.contains('\u{1b}'), "raw ESC reached stderr: {err:?}");
}

#[test]
fn a_newline_inside_a_string_is_named_in_a_parse_error() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "{\"a\": \"x\n").unwrap();
    let err = stderr_of(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        err.contains("(line 1, column 9: unexpected character `\\n`)"),
        "got: {err:?}"
    );
}

#[test]
fn parse_failure_error_names_json() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "{\"a\": 1,\n  oops}").unwrap();
    let err = stderr_of(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(
        err.contains("is not valid JSON (line 2, column 3: unexpected character `o`)"),
        "got: {err}"
    );
}

#[test]
fn plist_format_flag_is_a_usage_error_for_json() {
    // A plist-only flag isn't defined on the `json` subcommand, so clap rejects it
    // structurally at parse time (exit 2), rather than a runtime error message.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "{}").unwrap();

    let out = run(&[
        "json",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        "--plist-format",
        "xml",
    ]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unexpected argument '--plist-format'"),
        "got: {stderr}"
    );
}

// ----- number fidelity -----

#[test]
fn high_precision_numbers_survive_a_reconcile() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    // Values the app owns, none of which fit an f64: a long decimal and an
    // integer past u64. config-graft only passes them through.
    fs::write(
        &target,
        r#"{"ratio":1.2345678901234567890123,"id":123456789012345678901234567890,"a":1}"#,
    )
    .unwrap();
    fs::write(&desired, r#"{"a":2}"#).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());

    let written = fs::read_to_string(&target).unwrap();
    assert!(
        written.contains("1.2345678901234567890123"),
        "decimal was shortened:\n{written}"
    );
    assert!(
        written.contains("123456789012345678901234567890"),
        "integer was turned into a float:\n{written}"
    );

    // ... and re-applying changes nothing.
    let out = run(&[
        "json",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "re-apply was not a no-op");
}

#[test]
fn an_out_of_range_exponent_does_not_destroy_the_target() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    // `1e400` overflows f64. It must not make the whole file unreadable -- that
    // would treat TARGET as empty and replace every app-owned key with DESIRED.
    fs::write(&target, r#"{"huge":1e400,"keep":"mine","a":1}"#).unwrap();
    fs::write(&desired, r#"{"a":2}"#).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());

    let written = fs::read_to_string(&target).unwrap();
    assert!(written.contains("mine"), "clobbered an app key:\n{written}");
    // Byte-for-byte: the literal is carried through as the file spelled it, so the
    // assertion can name it rather than compare parsed values.
    assert!(
        written.contains("\"huge\": 1e400"),
        "lost the literal:\n{written}"
    );

    // And it stays put on a re-apply.
    let out = run(&[
        "json",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "re-apply was not a no-op");
}

#[test]
fn a_number_spelled_differently_still_prunes() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    // We managed `x` as 0.1; the app rewrote the file and spelled it 0.10 -- the
    // same number, not a user edit. Dropping it from DESIRED must still prune it.
    fs::write(&target, r#"{"x":0.10,"app":true}"#).unwrap();
    fs::write(&desired, r#"{}"#).unwrap();
    fs::write(&base, r#"{"x":0.1}"#).unwrap();

    let out = run(&[
        "json",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(v, serde_json::json!({"app": true}));
}

#[test]
fn the_serde_json_number_token_key_is_ordinary_data() {
    // Under serde_json's `arbitrary_precision`, an object whose first key was this
    // decoded to a bare number at every depth, and the rewrite was invisible after
    // the parse. The JSON codec no longer goes through serde_json, so the name
    // carries no meaning and needs no guard.
    let fx = Fixture::new("json");
    let desired = fx.desired();
    fs::write(&desired, r#"{"a":2}"#).unwrap();

    let kept = |name: &str, contents: &str| {
        let target = fx.dir().join(name);
        fs::write(&target, contents).unwrap();
        let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let written = fs::read_to_string(&target).unwrap();
        assert!(
            written.contains("$serde_json::private::Number"),
            "{name}: the app-owned object was rewritten:\n{written}"
        );
        written
    };

    kept(
        "root.json",
        r#"{"$serde_json::private::Number":"1","other":true}"#,
    );
    let nested = kept(
        "nested.json",
        r#"{"keep":{"$serde_json::private::Number":"1"},"a":1}"#,
    );
    // Still an object, not the bare number it used to collapse to.
    assert!(
        nested.contains("\"keep\": {"),
        "collapsed to a number:\n{nested}"
    );
    // A payload that is not a number at all was previously unparseable.
    kept(
        "nonnumeric.json",
        r#"{"keep":{"$serde_json::private::Number":"hello"}}"#,
    );
}

#[test]
fn the_number_token_as_a_value_is_an_ordinary_string() {
    // Only a *key* triggers the routing; as a value it is ordinary data.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"note":"$serde_json::private::Number","a":1}"#).unwrap();
    fs::write(&desired, r#"{"a":2}"#).unwrap();

    assert!(
        run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(written["note"], "$serde_json::private::Number");
    assert_eq!(written["a"], 2);
}

#[test]
fn a_number_spelled_differently_in_desired_does_not_rewrite_the_target() {
    // `2.5` and `2.50` are one number, so there is nothing for --diff to show --
    // and --check must agree rather than rewriting the file behind an empty diff.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "{\n  \"f\": 2.5\n}\n").unwrap();
    fs::write(&desired, r#"{"f":2.50}"#).unwrap();

    let out = run(&[
        "json",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "--check disagreed with --diff");
    assert!(fs::read_to_string(&target).unwrap().contains("2.5\n"));
}

#[test]
fn a_number_reaches_the_writer_spelled_as_the_file_spelled_it() {
    // serde_json rewrote an exponent while scanning (`1e1` -> `1e+1`), so the
    // engine never saw the source spelling and the run could only report it.
    // `json-syntax` keeps the literal, so there is nothing to report.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(
        &target,
        "{\n  \"x\": 1e1,\n  \"y\": 1E2,\n  \"z\": 2.50,\n  \"a\": 1\n}\n",
    )
    .unwrap();
    fs::write(&desired, r#"{"a":1}"#).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).is_empty(),
        "nothing was rewritten, so nothing should be reported: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let written = fs::read_to_string(&target).unwrap();
    for literal in ["1e1", "1E2", "2.50"] {
        assert!(
            written.contains(literal),
            "{literal} was respelled:\n{written}"
        );
    }

    // And an untouched file is still a no-op, not a rewrite.
    let out = run(&[
        "json",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0), "re-apply was not a no-op");
}

#[test]
fn an_unparseable_desired_is_reported_as_desired() {
    // The unreadable-TARGET wording says nothing about a DESIRED that fails to parse.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"a":1}"#).unwrap();
    fs::write(&desired, r#"{"a":"#).unwrap();

    let err = stderr_of(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(err.contains("DESIRED"), "got: {err}");
    assert!(
        !err.contains("refusing to treat it as empty"),
        "TARGET wording leaked onto the DESIRED path: {err}"
    );
}

#[test]
fn a_deeply_nested_target_is_refused_not_aborted() {
    // json-syntax parses iteratively but drops a `Value` recursively, so a depth
    // limit enforced after the tree is built still lets that drop run off the
    // stack and abort the process. Exit 1 with a diagnostic, never a signal.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    let deep = format!("{}1{}", r#"{"a":"#.repeat(50_000), "}".repeat(50_000));
    fs::write(&target, &deep).unwrap();
    fs::write(&desired, r#"{"a":1}"#).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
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
    assert!(!err.contains("not valid JSON"), "got: {err}");
    assert_eq!(fs::read_to_string(&target).unwrap(), deep);
}

#[test]
fn a_document_at_the_depth_cap_reconciles_end_to_end() {
    // The cap is only worth its number if a document sitting on it survives the
    // deepest path a run has: three nested-array inputs through the array merge,
    // diffed and written. Arrays nest one level under a key, so 511 of them
    // is the cap; the codec's own unit tests pin the exact boundary.
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let nest = |leaf: &str| format!(r#"{{"a":{}{leaf}{}}}"#, "[".repeat(511), "]".repeat(511));
    fs::write(&target, nest("1")).unwrap();
    fs::write(&desired, nest("2")).unwrap();
    fs::write(&base, nest("1")).unwrap();

    let out = run(&[
        "json",
        "--diff",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "a document at the cap did not survive a run: {out:?}"
    );
    assert!(fs::read_to_string(&target).unwrap().contains('2'));
}

#[test]
fn a_deeply_nested_desired_is_refused_not_aborted() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"a":1}"#).unwrap();
    fs::write(
        &desired,
        format!("{}1{}", r#"{"a":"#.repeat(50_000), "}".repeat(50_000)),
    )
    .unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "aborted instead of refusing: {out:?}"
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("DESIRED at"), "got: {err}");
    assert!(
        err.contains("nests deeper than the 512 levels config-graft reads"),
        "got: {err}"
    );
    assert!(!err.contains("not valid JSON"), "got: {err}");
    assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"a":1}"#);
}

#[test]
fn empty_containers_stay_inline_and_others_expand() {
    // json-syntax inlines short containers by default; config-graft asks it not
    // to, so output shape depends only on `--indent`. An empty one must still be
    // written `{}`/`[]`, or every managed file holding one would be reformatted.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"keep":{}}"#).unwrap();
    fs::write(&desired, r#"{"a":[],"b":{"c":[1]}}"#).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "{\n  \"keep\": {},\n  \"a\": [],\n  \"b\": {\n    \"c\": [\n      1\n    ]\n  }\n}\n"
    );
}

#[test]
fn warnings_are_printed_in_check_and_stdout_runs_too() {
    // SPEC section 5, Diagnostics: those runs report what a write would do, so
    // they say what it would warn about as well.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"l":["a"]}"#).unwrap();
    fs::write(&desired, r#"{"l":["b","b"]}"#).unwrap();
    let warning = "config-graft: warning: array `l` in DESIRED holds \"b\" 2 times";

    for (mode, code) in [("--check", 3), ("--stdout", 0)] {
        let out = run(&[
            "json",
            mode,
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
        ]);
        assert_eq!(out.status.code(), Some(code), "{mode}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(warning), "{mode}: {stderr}");
    }
    assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"l":["a"]}"#);
}

#[test]
fn warnings_reach_stderr_before_the_diff_and_the_output() {
    use std::io::Read;
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"l":["a"]}"#).unwrap();
    fs::write(&desired, r#"{"l":["b","b"]}"#).unwrap();

    for mode in ["--stdout", "--diff"] {
        // Both streams on one pipe, as under `2>&1`, so their order shows.
        let (mut reader, writer) = std::io::pipe().unwrap();
        let mut child = Command::new(BIN)
            .args(["json", mode])
            .args([&target, &desired])
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .spawn()
            .unwrap();
        let mut merged = String::new();
        reader.read_to_string(&mut merged).unwrap();
        assert!(child.wait().unwrap().success(), "{mode}: {merged}");
        let (first, rest) = merged.split_once('\n').unwrap();
        assert!(
            first.starts_with("config-graft: warning: "),
            "{mode}: {merged}"
        );
        assert!(!rest.is_empty(), "{mode}: {merged}");
        assert!(!rest.contains("warning"), "{mode}: {merged}");
    }
}

/// Run a reconcile of `desired` over `target` with `flags` and return its stderr.
fn warnings_of(target: &str, desired: &str, flags: &[&str]) -> String {
    let fx = Fixture::new("json");
    let (target_path, desired_path) = (fx.target(), fx.desired());
    fs::write(&target_path, target).unwrap();
    fs::write(&desired_path, desired).unwrap();
    let paths = [
        target_path.to_str().unwrap(),
        desired_path.to_str().unwrap(),
    ];
    let out = run(&[&["json", "--stdout"], flags, &paths[..]].concat());
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn values_in_warnings_and_the_diff_escape_terminal_controls() {
    let (csi, rlo) = (
        char::from_u32(0x9b).unwrap(),
        char::from_u32(0x202e).unwrap(),
    );
    let value = format!("{csi}2J{rlo}");
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, format!(r#"{{"a":["{value}","{value}"]}}"#)).unwrap();
    fs::write(&desired, format!(r#"{{"a":[],"b":"{value}"}}"#)).unwrap();
    let out = run(&[
        "json",
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let (stdout, stderr) = (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    );
    let escaped = r#""\u009b2J\u202e""#;
    assert!(
        stderr.contains(&format!("holds {escaped} 2 times")),
        "{stderr}"
    );
    assert!(stdout.contains(&format!("+ b = {escaped}")), "{stdout}");
    assert!(!stdout.contains([csi, rlo]) && !stderr.contains([csi, rlo]));
}

#[test]
fn a_key_holding_a_bracket_is_quoted_so_it_cannot_read_as_a_selector() {
    let stderr = warnings_of(
        r#"{"x":{"[b]":[3],"a[b]":[3],"plain":[3]}}"#,
        r#"{"x":{"[b]":[1,1],"a[b]":[1,1],"plain":[1,1]}}"#,
        &[],
    );
    assert!(stderr.contains("array `x.\"[b]\"` in DESIRED"), "{stderr}");
    assert!(stderr.contains("array `x.\"a[b]\"` in DESIRED"), "{stderr}");
    assert!(stderr.contains("array `x.plain` in DESIRED"), "{stderr}");
}

#[test]
fn a_keyed_record_selector_still_attaches_to_its_array() {
    let stderr = warnings_of(
        r#"{"servers":[{"name":"web","tags":["x","y"]}]}"#,
        r#"{"servers":[{"name":"web","tags":["y","x"]}]}"#,
        &["--merge-key", "name"],
    );
    assert!(stderr.contains("`servers[name=\"web\"].tags`"), "{stderr}");
}

#[test]
fn a_merge_key_scope_names_a_bracketed_key_as_written() {
    let stderr = warnings_of(
        r#"{"x":{"[s]":[{"n":"w","tags":["a","b"]}]}}"#,
        r#"{"x":{"[s]":[{"n":"w","tags":["b","a"]}]}}"#,
        &["--merge-key", "x.[s]=n"],
    );
    assert!(stderr.contains("`x.\"[s]\"[n=\"w\"].tags`"), "{stderr}");
}

#[test]
fn indent_is_capped_at_the_widest_the_writer_takes() {
    // The JSON writer takes a `u8` width; a wider one is refused rather than
    // written in some other shape.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, r#"{"a":1}"#).unwrap();
    let with_indent = |width: &str| {
        run(&[
            "json",
            "--stdout",
            "--indent",
            width,
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
        ])
    };

    let widest = with_indent("255");
    assert!(widest.status.success());
    let expected = format!("{{\n{}\"a\": 1\n}}\n", " ".repeat(255));
    assert_eq!(String::from_utf8_lossy(&widest.stdout), expected);

    let too_wide = with_indent("256");
    assert_eq!(too_wide.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&too_wide.stderr);
    assert!(
        stderr.contains("indent must be at most 255, got 256"),
        "got: {stderr}"
    );
}

#[test]
fn a_declared_negative_zero_replaces_zero() {
    let written = applies_then_settles(
        "json",
        br#"{"z":0.0,"i":0,"app":true}"#,
        br#"{"z":-0.0,"i":-0}"#,
        &[],
        "~ i: 0 => -0\n~ z: 0.0 => -0.0\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "{\n  \"z\": -0.0,\n  \"i\": -0,\n  \"app\": true\n}\n"
    );
}

#[test]
fn zero_and_negative_zero_are_two_array_members() {
    let written = applies_then_settles(
        "json",
        br#"{"a":[0.0]}"#,
        br#"{"a":[-0.0]}"#,
        &[],
        "~ a: [0.0] => [0.0,-0.0]\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "{\n  \"a\": [\n    0.0,\n    -0.0\n  ]\n}\n"
    );
}

#[test]
fn a_managed_negative_zero_the_app_unsigned_is_not_pruned() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target, r#"{"z":0.0}"#).unwrap();
    fs::write(&desired, "{}").unwrap();
    fs::write(&base, r#"{"z":-0.0}"#).unwrap();

    let out = run(&[
        "json",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"z":0.0}"#);
}

#[test]
fn an_unmanaged_negative_zero_keeps_its_sign() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"i":-0,"f":-0.0,"e":-0e5}"#).unwrap();
    fs::write(&desired, r#"{"x":1}"#).unwrap();

    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "{\n  \"i\": -0,\n  \"f\": -0.0,\n  \"e\": -0e5,\n  \"x\": 1\n}\n"
    );
}

#[test]
fn help_shows_the_indent_default() {
    let out = run(&["json", "-h"]);
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    let line = help
        .lines()
        .find(|line| line.trim_start().starts_with("--indent"))
        .expect("--indent is in json -h");
    assert!(line.ends_with("[default: 2]"), "got: {line}");
}

#[test]
fn diff_shows_an_empty_object_added() {
    let written = applies_then_settles(
        "json",
        br#"{"app":true}"#,
        br#"{"a":{},"b":{"c":{}}}"#,
        &[],
        "+ a = {}\n+ b.c = {}\n",
    );
    assert_eq!(
        String::from_utf8(written).unwrap(),
        "{\n  \"app\": true,\n  \"a\": {},\n  \"b\": {\n    \"c\": {}\n  }\n}\n"
    );
}

#[test]
fn diff_shows_an_empty_object_filled() {
    applies_then_settles(
        "json",
        br#"{"b":{}}"#,
        br#"{"b":{"y":2}}"#,
        &[],
        "- b = {}\n+ b.y = 2\n",
    );
}

#[test]
fn diff_shows_an_object_emptied_by_a_prune() {
    let fx = Fixture::new("json");
    let base = fx.base();
    fs::write(&base, r#"{"a":{"x":1}}"#).unwrap();
    applies_then_settles(
        "json",
        br#"{"a":{"x":1}}"#,
        br#"{"a":{}}"#,
        &["--base", base.to_str().unwrap()],
        "+ a = {}\n- a.x = 1\n",
    );
}

#[test]
fn diff_leaves_an_unchanged_empty_object_out() {
    applies_then_settles(
        "json",
        br#"{"b":{},"x":1}"#,
        br#"{"b":{},"x":2}"#,
        &[],
        "~ x: 1 => 2\n",
    );
}

#[test]
fn a_merge_key_identity_escapes_what_a_terminal_would_act_on() {
    // The duplicate warning names the record by its key, as a path names a keyed
    // record, so a bidi override or a C1 control in the key value is escaped there
    // too rather than reaching the terminal.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(
        &target,
        r#"{"s":[{"n":"a\u202eb\u0085","v":1},{"n":"a\u202eb\u0085","v":2}]}"#,
    )
    .unwrap();
    fs::write(&desired, r#"{"s":[{"n":"z"}]}"#).unwrap();

    let out = run(&[
        "json",
        "--merge-key",
        "n",
        "--stdout",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains(r#"holds [n="a\u202eb\u0085"] 2 times"#),
        "stderr was: {err}"
    );
    assert!(
        !err.contains(['\u{202e}', '\u{85}']),
        "a raw character reached the terminal: {err:?}"
    );
}

/// Stderr of a JSON run over `target` and `desired` (and `base`, if any) with
/// `flags`, which must succeed.
fn json_stderr(target: &str, desired: &str, base: Option<&str>, flags: &[&str]) -> String {
    let fx = Fixture::new("json");
    let (target_path, desired_path, base_path) = (fx.target(), fx.desired(), fx.base());
    fs::write(&target_path, target).unwrap();
    fs::write(&desired_path, desired).unwrap();
    let mut args = vec!["json"];
    args.extend(flags);
    args.push(target_path.to_str().unwrap());
    args.push(desired_path.to_str().unwrap());
    if let Some(base) = base {
        fs::write(&base_path, base).unwrap();
        args.push(base_path.to_str().unwrap());
    }
    let out = run(&args);
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{err}");
    err
}

/// The warning for an unmatched `--merge-key` scope written `scope`, in JSON.
fn unused_scope_line(scope: &str) -> String {
    format!(
        "config-graft: warning: --merge-key scope `{scope}` names no array in TARGET, \
         DESIRED or BASE, so it applies to nothing; a key a warning shows quoted \
         (`x.\"[b]\"`) is written unquoted in a scope (`x.[b]`), and inside a keyed \
         record a scope starts at the record\n"
    )
}

#[test]
fn a_merge_key_scope_naming_no_array_is_reported() {
    // The quoted form a warning prints is not how a scope spells the key, so a path
    // copied from a warning matches nothing; say so rather than merge by value.
    let target = r#"{"x":{"[b]":[{"id":1,"v":1}]}}"#;
    let desired = r#"{"x":{"[b]":[{"id":1,"v":2}]}}"#;
    let err = json_stderr(target, desired, None, &["--merge-key", r#"x."[b]"=id"#]);
    assert_eq!(err, unused_scope_line(r#"x."[b]""#));
    // Written unquoted, the same scope names the array and says nothing.
    let err = json_stderr(target, desired, None, &["--merge-key", "x.[b]=id"]);
    assert_eq!(err, "");
    // The same scope given twice is reported once.
    let err = json_stderr(
        target,
        desired,
        None,
        &["--merge-key", "nope=id", "--merge-key", "nope=name"],
    );
    assert_eq!(err, unused_scope_line("nope"));
    // Two spellings of one path are reported once too, in the words first given.
    let err = json_stderr(
        target,
        desired,
        None,
        &["--merge-key", "q. r=id", "--merge-key", "q.r=name"],
    );
    assert_eq!(err, unused_scope_line("q. r"));
    // A control character the scope holds is escaped, not written to the terminal.
    let err = json_stderr(target, desired, None, &["--merge-key", "z\u{1b}[31m=id"]);
    assert_eq!(err, unused_scope_line(r"z\u{1b}[31m"));
    // A record of an array no merge key can match is not where a scope starts, so
    // a scope that only names an array there is still reported.
    let records = r#"{"s":[{"tags":[{"id":1}]}]}"#;
    let err = json_stderr(records, records, None, &["--merge-key", "tags=id"]);
    assert_eq!(err, unused_scope_line("tags"));
}

#[test]
fn a_merge_key_scope_that_names_an_array_somewhere_is_quiet() {
    // Inside a keyed record, where the merge starts scopes again.
    let records = r#"{"s":[{"n":"a","tags":[{"id":1}]}]}"#;
    let err = json_stderr(
        records,
        records,
        None,
        &["--merge-key", "s=n", "--merge-key", "tags=id"],
    );
    assert_eq!(err, "");
    // An array only BASE still holds.
    let err = json_stderr(
        r#"{"a":1}"#,
        r#"{"a":2}"#,
        Some(r#"{"a":1,"gone":[{"id":1}]}"#),
        &["--merge-key", "gone=id"],
    );
    assert_eq!(err, "");
    // An array only DESIRED holds.
    let err = json_stderr(
        r#"{"a":1}"#,
        r#"{"new":[{"id":1}]}"#,
        None,
        &["--merge-key", "new=id"],
    );
    assert_eq!(err, "");
    // An unscoped field names no path, so it is never reported.
    let err = json_stderr(r#"{"a":1}"#, r#"{"a":2}"#, None, &["--merge-key", "id"]);
    assert_eq!(err, "");
}

#[test]
fn a_warning_names_an_empty_key_as_diff_does() {
    // An empty key is a key like any other, so a warning about the array under it
    // names it `""` rather than leaving nothing between the separators.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"l":{"":[1,1]}}"#).unwrap();
    fs::write(&desired, r#"{"l":{"":[2]}}"#).unwrap();
    let out = run(&["json", target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "config-graft: warning: array `l.\"\"` in TARGET holds 1 2 times; array \
         membership is a set, so one is in the result\n"
    );
}

#[test]
fn a_target_already_holding_the_result_is_left_in_its_own_layout() {
    // Compact, with the app's own key order and spelling: nothing about it is the
    // layout config-graft writes, but its value is already the result.
    let compact = r#"{"b":2,"a":1.50}"#;
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, compact).unwrap();
    fs::write(&desired, r#"{"a":1.5}"#).unwrap();
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];
    let run_with = |flags: &[&str]| run(&[&["json"][..], flags, &paths].concat());

    for flags in [&["--check", "--diff"][..], &["--indent", "4"], &[]] {
        let out = run_with(flags);
        assert_eq!(out.status.code(), Some(0), "{flags:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{flags:?}: {out:?}");
        assert_eq!(fs::read_to_string(&target).unwrap(), compact, "{flags:?}");
    }

    // A change to the value rewrites it in config-graft's own layout.
    fs::write(&desired, r#"{"a":3}"#).unwrap();
    assert!(run_with(&[]).status.success());
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "{\n  \"b\": 2,\n  \"a\": 3\n}\n"
    );
}

#[test]
fn check_with_stdout_prints_the_canonical_layout_of_a_target_left_as_it_is() {
    let compact = r#"{"a":1,"b":2}"#;
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, compact).unwrap();
    fs::write(&desired, r#"{"a":1}"#).unwrap();

    let out = run(&[
        "json",
        "--check",
        "--stdout",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "{\n  \"a\": 1,\n  \"b\": 2\n}\n"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), compact);
}

/// The inputs are judged DESIRED first, then TARGET, then BASE, and the first that
/// cannot be used ends the run alone: a DESIRED that cannot be reconciled toward is
/// reported over a TARGET that cannot be read, and that TARGET ends the run before
/// BASE is read, so an unusable BASE goes unreported.
#[test]
fn the_inputs_are_judged_desired_then_target_then_base() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let (t, d, b) = (
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    );
    fs::write(&target, "{ not valid").unwrap();
    fs::write(&base, "[1]").unwrap();

    for (desired_bytes, refusal) in [
        (
            "{ not valid",
            format!("config-graft: DESIRED at {d} is not valid JSON ("),
        ),
        (
            "[1]",
            format!("config-graft: DESIRED must be a JSON object: {d}\n"),
        ),
        (
            "",
            format!("config-graft: DESIRED at {d} does not exist or is empty"),
        ),
    ] {
        fs::write(&desired, desired_bytes).unwrap();
        let err = stderr_of(&["json", t, d, b]);
        assert!(err.starts_with(&refusal), "{desired_bytes:?}: {err}");
        assert_eq!(err.lines().count(), 1, "{desired_bytes:?}: {err}");
    }

    fs::write(&desired, "{}").unwrap();
    let err = stderr_of(&["json", t, d, b]);
    assert!(
        err.starts_with(&format!("config-graft: {t} exists but is not valid JSON (")),
        "{err}"
    );
    assert_eq!(err.lines().count(), 1, "{err}");
}
