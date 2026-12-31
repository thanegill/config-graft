//! Output written to a pipe nobody reads. Its own test binary: on macOS
//! `std::io::pipe` sets CLOEXEC in a second step after `pipe(2)`, so a child a
//! sibling test spawns in between inherits the read end, the pipe gains a reader,
//! and the write a test here needs to fail succeeds. No other binary's tests run in
//! this process, and these hold [`SPAWNING`] from making the pipe until their child
//! has started, so none of them spawns while another's pipe is open. Every child
//! here is spawned through [`run_with_closed`] for that reason.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;

mod common;
use common::{Fixture, BIN};

static SPAWNING: Mutex<()> = Mutex::new(());

/// Which of the child's output streams has no reader.
#[derive(Clone, Copy)]
enum Closed {
    Neither,
    Stdout,
    Stderr,
}

/// Run config-graft's `format` with `flags`, `target` and `desired`, and `closed`
/// connected to a pipe whose read end is dropped *before* spawning, so the pipe has
/// no reader at all and the child's write to it fails with EPIPE deterministically
/// -- no race against a small write landing in the pipe buffer, as there is with a
/// reader held past spawn. The other stream, or both under `Neither`, is piped and
/// read.
fn run_with_closed(
    closed: Closed,
    format: &str,
    flags: &[&str],
    target: &Path,
    desired: &Path,
) -> Output {
    let child = {
        let _spawning = SPAWNING
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (reader, writer) = std::io::pipe().expect("create pipe");
        drop(reader);
        let mut command = Command::new(BIN);
        command.arg(format).args(flags).args([target, desired]);
        match closed {
            Closed::Neither => command.stdout(Stdio::piped()).stderr(Stdio::piped()),
            Closed::Stdout => command.stdout(writer).stderr(Stdio::piped()),
            Closed::Stderr => command.stdout(Stdio::piped()).stderr(writer),
        };
        command.spawn().expect("spawn config-graft")
    };
    child.wait_with_output().expect("wait config-graft")
}

/// A failed `--stdout` write must surface as exit 1, not a silent success that
/// could truncate a redirected file.
#[test]
fn stdout_write_failure_is_reported() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"keep":1}"#).unwrap();
    fs::write(&desired, r#"{"a":1}"#).unwrap();

    let out = run_with_closed(Closed::Stdout, "json", &["--stdout"], &target, &desired);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains("writing to stdout"), "stderr: {stderr}");
}

/// Output whose last line has no line break stays in the buffer until it is flushed, so
/// that is where the write fails.
#[test]
fn a_failed_flush_is_reported() {
    let fx = Fixture::new("xml");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, "<c a=\"1\"/>").unwrap();
    fs::write(&desired, "<c a=\"1\"/>").unwrap();

    let out = run_with_closed(Closed::Stdout, "xml", &["--stdout"], &target, &desired);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert!(stderr.contains("writing to stdout"), "stderr: {stderr}");
}

/// A `--diff` nobody can read is an error (exit 1) rather than a panic (exit 101),
/// with or without `--check`, and nothing is written after it.
#[test]
fn diff_write_failure_is_reported_and_nothing_is_written() {
    for mode in [&["--diff"][..], &["--diff", "--check"]] {
        let fx = Fixture::new("json");
        let (target, desired) = (fx.target(), fx.desired());
        fs::write(&target, r#"{"keep":1}"#).unwrap();
        fs::write(&desired, r#"{"a":1}"#).unwrap();

        let out = run_with_closed(Closed::Stdout, "json", mode, &target, &desired);

        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{mode:?}: {stderr}");
        assert!(stderr.contains("writing to stdout"), "{mode:?}: {stderr}");
        assert!(!stderr.contains("panicked"), "{mode:?}: {stderr}");
        assert_eq!(fs::read_to_string(&target).unwrap(), r#"{"keep":1}"#);
    }
}

/// A warning nobody can read is lost, and the run goes on: TARGET's repeated
/// element warns, and the apply still lands with exit 0.
#[test]
fn a_warning_to_a_closed_stderr_does_not_stop_the_run() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&target, r#"{"xs":[1,1]}"#).unwrap();
    fs::write(&desired, r#"{"xs":[2]}"#).unwrap();

    let check = run_with_closed(Closed::Neither, "json", &["--check"], &target, &desired);
    assert!(
        String::from_utf8_lossy(&check.stderr).starts_with("config-graft: warning: "),
        "the run has to warn for this to test anything: {check:?}"
    );

    let out = run_with_closed(Closed::Stderr, "json", &[], &target, &desired);

    assert_eq!(out.status.code(), Some(0));
    let written: serde_json::Value = serde_json::from_slice(&fs::read(&target).unwrap()).unwrap();
    assert_eq!(written, serde_json::json!({"xs": [1, 2]}));
}

/// An error nobody can read still exits 1.
#[test]
fn an_error_to_a_closed_stderr_still_exits_1() {
    let fx = Fixture::new("json");
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "not json").unwrap();

    let out = run_with_closed(Closed::Stderr, "json", &[], &target, &desired);

    assert_eq!(out.status.code(), Some(1));
}
