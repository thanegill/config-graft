//! Run-level CLI tests: how a run reads its inputs, settles its disposition,
//! orders its output and writes TARGET, whatever the format. JSON is the vehicle.

use std::fs;
use std::process::Command;

mod common;
use common::{run, stderr_of, Fixture, BIN};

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
fn a_refused_run_prints_no_warnings() {
    // A warning says what the run does; one whose write is refused does nothing.
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    let real = fx.dir().join("real.json");
    fs::write(&real, r#"{"l":["a"]}"#).unwrap();
    std::os::unix::fs::symlink(&real, &target).unwrap();
    fs::write(&desired, r#"{"l":["b","b"]}"#).unwrap();

    for mode in [&["--check"][..], &[]] {
        let out = run(&[
            &["json"][..],
            mode,
            &[target.to_str().unwrap(), desired.to_str().unwrap()],
        ]
        .concat());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{mode:?}: {stderr}");
        assert!(stderr.contains("symlink"), "{mode:?}: {stderr}");
        assert!(!stderr.contains("warning"), "{mode:?}: {stderr}");
    }
    assert_eq!(fs::read_to_string(&real).unwrap(), r#"{"l":["a"]}"#);
}

#[test]
fn a_refused_run_still_reports_a_base_it_cannot_use() {
    // BASE is reported as it is read, before the write is prepared (SPEC
    // section 5, Diagnostics).
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let real = fx.dir().join("real.json");
    fs::write(&real, r#"{"a":1}"#).unwrap();
    std::os::unix::fs::symlink(&real, &target).unwrap();
    fs::write(&desired, r#"{"a":2}"#).unwrap();
    fs::write(&base, "{").unwrap();
    let out = run(&[
        "json",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("BASE cannot be used"), "{stderr}");
    assert!(stderr.contains("symlink"), "{stderr}");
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

/// The inputs are judged DESIRED first, then BASE, then TARGET: a DESIRED that
/// cannot be reconciled toward ends the run alone, before BASE is read, and an
/// unusable BASE is reported, and set aside, before a TARGET that does not parse
/// ends the run.
#[test]
fn the_inputs_are_judged_desired_then_base_then_target() {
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
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(
        lines.first().copied(),
        Some(
            format!(
                "config-graft: warning: BASE cannot be used, so this run reconciles without \
                 it and prunes nothing: {b} is valid JSON but its root is not an object"
            )
            .as_str()
        ),
        "{err}"
    );
    assert!(
        lines[1].starts_with(&format!("config-graft: {t} exists but is not valid JSON (")),
        "{err}"
    );
    assert_eq!(lines.len(), 2, "{err}");
}

/// The path of a value below 500 keys of 300 characters each is as long as the file's
/// other half, 15,000 values, so a copy of it for each of them would take gigabytes.
/// Linux alone, since macOS does not limit a process's memory.
#[cfg(target_os = "linux")]
#[test]
fn a_deep_document_takes_memory_by_its_size() {
    let fx = Fixture::new("json");
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    let (levels, key) = (500, "k".repeat(300));
    let values: Vec<String> = (0..15_000).map(|n| format!("\"{n}\":1")).collect();
    let document = format!(
        "{}{{{}}}{}",
        format!("{{\"{key}\":").repeat(levels),
        values.join(","),
        "}".repeat(levels)
    );
    fs::write(&target, &document).unwrap();
    fs::write(&base, &document).unwrap();
    fs::write(&desired, document.replace("\"7\":1", "\"7\":2")).unwrap();
    for flags in [&["--diff"][..], &["--merge-key", "x=id"]] {
        let out = Command::new("sh")
            .args(["-c", "ulimit -v 500000 && exec \"$0\" \"$@\"", BIN])
            .args(["json", "--check"])
            .args(flags)
            .args([&target, &desired, &base])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "{flags:?}: {:?}", out.stderr);
    }
}

/// The file size limit ends the run with a signal in the middle of the write, as a
/// `kill` or a power cut would.
#[test]
fn an_interrupted_write_leaves_a_temp_file_named_for_config_graft() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "{\"app\": 1}\n").unwrap();
    fs::write(&desired, format!("{{\"a\": \"{}\"}}", "x".repeat(5000))).unwrap();
    let out = Command::new("sh")
        .args(["-c", "ulimit -f 1 && exec \"$0\" \"$@\"", BIN, "json"])
        .args([&target, &desired])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), None, "ended by a signal: {out:?}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "{\"app\": 1}\n");
    let leftovers: Vec<String> = fs::read_dir(fx.dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    assert!(
        leftovers[0].starts_with(".config-graft-tmp."),
        "{leftovers:?}"
    );
}
