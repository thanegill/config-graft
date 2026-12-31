//! `directory` subcommand CLI integration tests.

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Command;

mod common;
use common::{run, Fixture};

/// Run config-graft's `directory` subcommand with the given trailing args.
fn graft(args: &[&str]) -> std::process::Output {
    let mut v = vec!["directory"];
    v.extend_from_slice(args);
    run(&v)
}

/// Write a file, creating parent directories as needed.
fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn first_apply_creates_tree() {
    let fx = Fixture::tree();
    let target = fx.target(); // does not exist yet
    let desired = fx.desired();
    write(&desired.join("a/b.txt"), "deep");
    write(&desired.join("c.txt"), "top");

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert_eq!(read(&target.join("a/b.txt")), "deep");
    assert_eq!(read(&target.join("c.txt")), "top");
}

#[test]
fn base_given_both_ways_is_a_usage_error() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("c.txt"), "top");
    let desired = desired.to_str().unwrap();

    let out = graft(&[
        "--base",
        desired,
        target.to_str().unwrap(),
        desired,
        desired,
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!target.exists(), "a refused run created TARGET");
}

#[test]
fn app_owned_file_is_preserved_untouched() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("app.log"), "app data");
    write(&desired.join("x.txt"), "managed");

    let ino_before = fs::metadata(target.join("app.log")).unwrap().ino();
    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());

    assert_eq!(read(&target.join("x.txt")), "managed");
    assert_eq!(read(&target.join("app.log")), "app data");
    // Minimal-touch: the unchanged app file keeps its inode (not rewritten).
    assert_eq!(
        fs::metadata(target.join("app.log")).unwrap().ino(),
        ino_before
    );
}

#[test]
fn prunes_dropped_file_when_unchanged() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&target.join("f.txt"), "v1");
    write(&desired.join("keep.txt"), "k");
    write(&base.join("f.txt"), "v1"); // f.txt was ours; target still == base

    let out = graft(&[
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(!target.join("f.txt").exists()); // pruned
    assert_eq!(read(&target.join("keep.txt")), "k");
}

#[test]
fn keeps_user_edited_file_on_prune() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&target.join("f.txt"), "user edit"); // diverged from base
    write(&desired.join("keep.txt"), "k");
    write(&base.join("f.txt"), "v1");

    let out = graft(&[
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert_eq!(read(&target.join("f.txt")), "user edit"); // not pruned
}

#[test]
fn prune_collapses_emptied_parent_dir() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&target.join("sub/only.txt"), "v");
    write(&desired.join("keep.txt"), "k");
    write(&base.join("sub/only.txt"), "v");

    let out = graft(&[
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(!target.join("sub").exists()); // file pruned, empty parent collapsed
}

#[test]
fn prune_removes_a_dir_the_app_already_emptied() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    fs::create_dir_all(target.join("sub")).unwrap();
    write(&desired.join("keep.txt"), "k");
    write(&base.join("sub/only.txt"), "v");

    let out = graft(&[
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert!(!target.join("sub").exists()); // its own attributes leaf is pruned
}

#[test]
fn empty_desired_tree_prunes_managed_files_and_keeps_the_rest() {
    // The contract the Nix modules' prune of a removed `managedDirectory` entry
    // leans on: the target is reconciled against an empty DESIRED tree with the
    // entry's last-applied tree as BASE, both store paths and so read-only (0555
    // directories, 0444 files). Managed files go and their emptied directories
    // collapse, a file the app wrote or edited away from BASE stays, and without
    // `--manage-root` the target keeps its own mode, not the empty DESIRED's.
    if !permissions_enforced("empty_desired_tree_prunes_managed_files_and_keeps_the_rest") {
        return;
    }
    let dir = ScratchDir::new();
    let target = dir.path().join("target");
    let desired = dir.path().join("empty");
    let base = dir.path().join("base");
    fs::create_dir_all(&desired).unwrap();
    write(&base.join("managed.txt"), "v1");
    write(&base.join("edited.txt"), "v1");
    write(&base.join("sub/nested.txt"), "v2");
    write(&target.join("managed.txt"), "v1");
    write(&target.join("edited.txt"), "app edit");
    write(&target.join("sub/nested.txt"), "v2");
    write(&target.join("app.txt"), "app");
    chmod_tree(&base, 0o555, 0o444);
    chmod_tree(&desired, 0o555, 0o444);
    for file in ["managed.txt", "sub/nested.txt"] {
        fs::set_permissions(target.join(file), fs::Permissions::from_mode(0o444)).unwrap();
    }
    fs::set_permissions(target.join("sub"), fs::Permissions::from_mode(0o555)).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();

    let out = graft(&[
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!target.join("managed.txt").exists());
    assert!(!target.join("sub").exists());
    assert_eq!(read(&target.join("edited.txt")), "app edit");
    assert_eq!(read(&target.join("app.txt")), "app");
    assert_eq!(mode_of(&target), 0o700);
}

#[test]
fn no_prune_keeps_dropped_file() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&target.join("f.txt"), "v1");
    write(&desired.join("keep.txt"), "k");
    write(&base.join("f.txt"), "v1");

    let out = graft(&[
        "--no-prune",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    assert_eq!(read(&target.join("f.txt")), "v1"); // kept despite matching base
}

#[test]
fn type_change_file_to_dir() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("p"), "i am a file");
    write(&desired.join("p/inner.txt"), "now a dir");

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success());
    assert!(target.join("p").is_dir());
    assert_eq!(read(&target.join("p/inner.txt")), "now a dir");
}

#[test]
fn refuses_file_over_app_populated_dir() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    // The app filled p/ with content never under management (no BASE, not in DESIRED).
    write(&target.join("p/app.txt"), "app data");
    write(&desired.join("p"), "now a file");
    // Walked before `p`, so a refusal made mid-walk would already have written it.
    write(&target.join("a.txt"), "old");
    write(&desired.join("a.txt"), "new");
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];

    let check = graft(&[&["--check", "--diff"], &paths[..]].concat());
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    assert!(String::from_utf8_lossy(&check.stderr).contains("refusing to replace directory"));
    assert!(String::from_utf8_lossy(&check.stdout).contains("p/app.txt"));

    let out = graft(&paths);
    assert_eq!(out.status.code(), Some(1)); // refused, not rm -rf'd
    assert_eq!(read(&target.join("p/app.txt")), "app data"); // preserved
    assert_eq!(read(&target.join("a.txt")), "old"); // refused before any write
}

#[test]
fn refuses_file_over_a_dir_holding_an_unreadable_app_file() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    // The app file is never opened, so the refusal, not a read error, stops the run.
    if !write_unreadable(&target.join("p/app.lock"), "lock") {
        eprintln!(
            "skipping refuses_file_over_a_dir_holding_an_unreadable_app_file: perms not enforced"
        );
        return;
    }
    write(&desired.join("p"), "now a file");
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];

    for mode in [&["--check"][..], &[]] {
        let out = graft(&[mode, &paths[..]].concat());
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("refusing to replace directory"), "{stderr}");
    }
    assert!(target.join("p/app.lock").exists());
}

#[test]
fn no_prune_refuses_file_over_a_managed_only_dir() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&target.join("p/inner.txt"), "was a dir");
    write(&base.join("p/inner.txt"), "was a dir");
    write(&desired.join("p"), "now a file");
    let paths = [
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];

    let refuses = || {
        for mode in [&["--no-prune", "--check"][..], &["--no-prune"]] {
            let out = graft(&[mode, &paths[..]].concat());
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(stderr.contains("refusing to replace directory"), "{stderr}");
        }
    };

    refuses();
    assert_eq!(read(&target.join("p/inner.txt")), "was a dir");

    // Even an empty directory BASE lists: removing it is still a deletion.
    fs::create_dir(target.join("e")).unwrap();
    fs::create_dir(base.join("e")).unwrap();
    fs::remove_file(target.join("p/inner.txt")).unwrap();
    fs::remove_dir(target.join("p")).unwrap();
    fs::remove_dir_all(base.join("p")).unwrap();
    fs::remove_file(desired.join("p")).unwrap();
    write(&desired.join("e"), "now a file");
    refuses();
    assert!(target.join("e").is_dir());
}

#[test]
fn allows_file_over_managed_only_dir() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    // p/ held only managed content (present in BASE), so replacing it is allowed.
    write(&target.join("p/inner.txt"), "was a dir");
    write(&base.join("p/inner.txt"), "was a dir");
    write(&desired.join("p"), "now a file");
    let paths = [
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];

    let check = graft(&[&["--check"], &paths[..]].concat());
    assert_eq!(check.status.code(), Some(3), "{check:?}");
    let out = graft(&paths);
    assert!(out.status.success(), "{out:?}");
    assert!(target.join("p").is_file());
    assert_eq!(read(&target.join("p")), "now a file");
}

#[test]
fn diff_escapes_terminal_controls_in_a_symlink_target() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::create_dir_all(&desired).unwrap();
    let (escape, csi) = (char::from(0x1b_u8), char::from_u32(0x9b).unwrap());
    symlink(format!("x{escape}[31m{csi}y\nz"), desired.join("link")).unwrap();

    let out = graft(&[
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let diff = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        diff,
        concat!(r"+ link = -> x\u001b[31m\u009by\u000az", "\n")
    );
}

#[test]
fn creates_and_updates_symlinks() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::create_dir_all(&desired).unwrap();
    symlink("/old/target", desired.join("link")).unwrap();

    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(
        fs::read_link(target.join("link"))
            .unwrap()
            .to_str()
            .unwrap(),
        "/old/target"
    );

    // Retarget the symlink and re-apply.
    fs::remove_file(desired.join("link")).unwrap();
    symlink("/new/target", desired.join("link")).unwrap();
    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(
        fs::read_link(target.join("link"))
            .unwrap()
            .to_str()
            .unwrap(),
        "/new/target"
    );
}

#[test]
fn dangling_symlink_is_allowed() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::create_dir_all(&desired).unwrap();
    symlink("/does/not/exist", desired.join("link")).unwrap();

    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert!(fs::symlink_metadata(target.join("link"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn symlink_with_a_name_near_the_length_limit_is_written() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::create_dir_all(&target).unwrap();
    fs::create_dir_all(&desired).unwrap();
    let name = "l".repeat(250);
    symlink("/new/target", desired.join(&name)).unwrap();
    symlink("/old/target", target.join(&name)).unwrap();

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_link(target.join(&name)).unwrap(),
        Path::new("/new/target")
    );
    let entries: Vec<_> = fs::read_dir(&target).unwrap().flatten().collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
}

#[test]
fn symlink_to_dir_is_not_followed() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("realdir/f.txt"), "real");
    symlink("realdir", desired.join("link")).unwrap();

    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    // The link is a symlink to "realdir", not a copied directory tree.
    assert!(fs::symlink_metadata(target.join("link"))
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(
        fs::read_link(target.join("link"))
            .unwrap()
            .to_str()
            .unwrap(),
        "realdir"
    );
    assert_eq!(read(&target.join("realdir/f.txt")), "real");
}

#[test]
fn refuses_special_file_in_target() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::create_dir_all(&target).unwrap();
    write(&desired.join("x.txt"), "managed");

    // A FIFO in the tree is a type we can't reconcile.
    let fifo = target.join("pipe");
    let made = Command::new("mkfifo").arg(&fifo).status();
    if !matches!(made, Ok(s) if s.success()) {
        eprintln!("skipping: mkfifo unavailable");
        return;
    }

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("unsupported file type"), "got: {err}");
    assert!(!target.join("x.txt").exists()); // nothing written
}

#[test]
fn a_file_name_in_a_refusal_cannot_forge_a_line() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("x.txt"), "managed");
    let name = "caf\u{e9} 'a'\u{202f}b\nconfig-graft: \u{1b}[32mdone";
    fs::create_dir_all(&target).unwrap();
    let made = Command::new("mkfifo").arg(target.join(name)).status();
    if !matches!(made, Ok(s) if s.success()) {
        eprintln!("skipping: mkfifo unavailable");
        return;
    }

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8(out.stderr).unwrap();
    assert_eq!(err.lines().count(), 1, "{err:?}");
    let shown = "caf\u{e9} 'a'\u{202f}b\\nconfig-graft: \\u{1b}[32mdone";
    assert!(err.contains(shown), "{err:?}");
}

#[test]
fn a_dangling_link_as_target_is_refused_by_check_too() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::create_dir_all(&desired).unwrap();
    symlink("nowhere", &target).unwrap();
    let missing = target.with_file_name("nowhere");
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];

    let out = graft(&paths);
    assert!(out.status.success(), "nothing to write: {out:?}");

    write(&desired.join("f"), "x");
    for flags in [&["--check"][..], &[]] {
        let out = graft(&[flags, &paths].concat());
        assert_eq!(out.status.code(), Some(1), "{flags:?}: {out:?}");
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!(
                "config-graft: {} points into {}, which is not an existing directory; \
                 refusing to create it\n",
                target.display(),
                missing.display()
            )
        );
    }
    assert!(fs::symlink_metadata(&target).unwrap().is_symlink());

    // The same for a TARGET below such a link.
    let below = target.join("sub/dir");
    for flags in [&["--check"][..], &[]] {
        let out = graft(&[flags, &[below.to_str().unwrap(), paths[1]]].concat());
        assert_eq!(out.status.code(), Some(1), "{flags:?}: {out:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        let named = format!("config-graft: {} points into", target.display());
        assert!(err.starts_with(&named), "{flags:?}: {err}");
    }

    fs::create_dir(&missing).unwrap();
    assert!(graft(&paths).status.success());
    assert_eq!(read(&missing.join("f")), "x");
}

#[test]
fn non_directory_target_errors() {
    let fx = Fixture::tree();
    let target = fx.target(); // a plain file, not a dir
    fs::write(&target, "i am a file").unwrap();
    let desired = fx.desired();
    write(&desired.join("x.txt"), "managed");

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(read(&target), "i am a file"); // untouched
}

#[test]
fn missing_desired_error_is_distinct() {
    let fx = Fixture::tree();
    let target = fx.target();
    let desired = fx.desired(); // does not exist

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    // A *missing* DESIRED says so, distinct from a DESIRED that is a plain file.
    assert!(err.contains("does not exist"), "got: {err}");
}

#[test]
fn non_directory_desired_says_not_a_directory() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::write(&desired, "i am a file").unwrap(); // exists, but not a directory

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not a directory"), "got: {err}");
}

#[test]
fn check_reports_pending_and_writes_nothing() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("a.txt"), "hi");

    let out = graft(&[
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3));
    assert!(!target.exists()); // nothing created
}

#[test]
fn check_is_clean_after_apply() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("a.txt"), "hi");

    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    let out = graft(&[
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn diff_reports_added_removed_changed_with_slash_paths() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&target.join("change.txt"), "1");
    write(&target.join("gone.txt"), "x");
    write(&desired.join("change.txt"), "22");
    write(&desired.join("sub/new.txt"), "n");
    write(&base.join("change.txt"), "1");
    write(&base.join("gone.txt"), "x");

    let out = graft(&[
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    // The owner (uid:gid) suffix varies by machine, so match the stable prefix.
    let diff = String::from_utf8(out.stdout).unwrap();
    assert!(diff.contains("- gone.txt = file(1 bytes, 0644,"), "{diff}");
    assert!(
        diff.contains("~ change.txt: file(1 bytes, 0644,")
            && diff.contains("=> file(2 bytes, 0644,"),
        "{diff}"
    );
    assert!(
        diff.contains("+ sub/new.txt = file(1 bytes, 0644,"),
        "{diff}"
    );
}

#[test]
fn diff_tells_equal_lengths_apart_and_lists_a_new_directory_once() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("same-length"), "1");
    write(&desired.join("same-length"), "2");
    write(&target.join("a"), "1");
    write(&desired.join("a/b"), "2");

    let out = graft(&[
        "--check",
        "--diff",
        "--no-owner",
        "--xattrs",
        "none",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "- a = file(1 bytes, 0644, ?:?)\n\
         + a/ = dir(0755, ?:?)\n\
         + a/b = file(1 bytes, 0644, ?:?)\n\
         ~ same-length: file(1 bytes, sha256:6b86b273, 0644, ?:?) => \
         file(1 bytes, sha256:d4735e3a, 0644, ?:?)\n"
    );
}

#[test]
fn diff_calls_a_long_file_different() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    let long = "1".repeat(128 * 1024 + 1);
    write(&target.join("long"), &long);
    write(&desired.join("long"), &long.replacen('1', "2", 1));

    let out = graft(&[
        "--check",
        "--diff",
        "--no-owner",
        "--xattrs",
        "none",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "~ long: file(131073 bytes, contents differ, 0644, ?:?) => \
         file(131073 bytes, contents differ, 0644, ?:?)\n"
    );
}

#[test]
fn diff_of_a_mode_change_ignores_contents() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("f"), "1");
    write(&desired.join("f"), "2");
    fs::set_permissions(desired.join("f"), fs::Permissions::from_mode(0o755)).unwrap();

    let out = graft(&[
        "--check",
        "--diff",
        "--no-owner",
        "--xattrs",
        "none",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "~ f: file(1 bytes, 0644, ?:?) => file(1 bytes, 0755, ?:?)\n"
    );
}

#[test]
fn stdout_flag_is_a_usage_error_for_directory() {
    // The directory subcommand no longer exposes `--stdout`, so clap rejects it
    // structurally as a usage error (exit 2), not a runtime error.
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("a.txt"), "hi");

    let out = graft(&[
        "--stdout",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn mode_is_set_on_create_and_changed_on_update() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    let script = desired.join("run.sh");
    write(&script, "#!/bin/sh\n");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(mode_of(&target.join("run.sh")), 0o755); // exec bit landed

    // Same contents, different mode -> a changed leaf -> rewrite with new mode.
    fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
    let pending = graft(&[
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(pending.status.code(), Some(3)); // mode-only change is pending
    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(mode_of(&target.join("run.sh")), 0o644);
}

/// Chmod `path` and everything under it: directories to `dir_mode`, files to
/// `file_mode`. Each directory is opened before its entries are visited, so a
/// second call undoes a read-only first one. Best-effort, safe while unwinding.
fn chmod_tree(path: &Path, dir_mode: u32, file_mode: u32) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if !meta.is_dir() {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(file_mode));
        return;
    }
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            chmod_tree(&entry.path(), dir_mode, file_mode);
        }
    }
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(dir_mode));
}

/// A tempdir whose read-only trees are opened up again before it is removed.
struct ScratchDir(tempfile::TempDir);

impl ScratchDir {
    fn new() -> Self {
        ScratchDir(tempfile::tempdir().unwrap())
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        chmod_tree(self.0.path(), 0o755, 0o644);
    }
}

/// Whether a directory without owner-write refuses its owner here. As root it
/// doesn't, and the read-only tests would pass with or without the fix.
fn permissions_enforced(test: &str) -> bool {
    let dir = ScratchDir::new();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let enforced = fs::write(dir.path().join("probe"), "").is_err();
    if !enforced {
        eprintln!("skipping {test}: permissions not enforced");
    }
    enforced
}

#[test]
fn readonly_tree_is_updated_and_pruned_on_a_later_apply() {
    if !permissions_enforced("readonly_tree_is_updated_and_pruned_on_a_later_apply") {
        return;
    }
    // A Nix store `source`: directories 0555, files 0444.
    let dir = ScratchDir::new();
    let target = dir.path().join("target");
    let d1 = dir.path().join("d1");
    let d2 = dir.path().join("d2");
    write(&d1.join("sub/f"), "one");
    write(&d1.join("gone/g"), "g");
    write(&d2.join("sub/f"), "two");
    chmod_tree(&d1.join("sub"), 0o555, 0o444);
    chmod_tree(&d1.join("gone"), 0o555, 0o444);
    chmod_tree(&d2.join("sub"), 0o555, 0o444);

    let first = graft(&[target.to_str().unwrap(), d1.to_str().unwrap()]);
    assert!(first.status.success(), "{first:?}");
    let second = graft(&[
        target.to_str().unwrap(),
        d2.to_str().unwrap(),
        d1.to_str().unwrap(),
    ]);
    assert!(second.status.success(), "{second:?}");
    assert_eq!(read(&target.join("sub/f")), "two");
    assert_eq!(mode_of(&target.join("sub")), 0o555);
    assert!(!target.join("gone").exists());
    let check = graft(&[
        "--check",
        target.to_str().unwrap(),
        d2.to_str().unwrap(),
        d1.to_str().unwrap(),
    ]);
    assert_eq!(check.status.code(), Some(0), "{check:?}");
}

#[test]
fn dropped_readonly_dir_holding_app_files_is_pruned_around_them() {
    if !permissions_enforced("dropped_readonly_dir_holding_app_files_is_pruned_around_them") {
        return;
    }
    let dir = ScratchDir::new();
    let target = dir.path().join("target");
    let d1 = dir.path().join("d1");
    let d2 = dir.path().join("d2");
    write(&d1.join("x/f"), "managed");
    chmod_tree(&d1.join("x"), 0o555, 0o444);
    fs::create_dir(&d2).unwrap();

    let first = graft(&[target.to_str().unwrap(), d1.to_str().unwrap()]);
    assert!(first.status.success(), "{first:?}");
    chmod_tree(&target.join("x"), 0o755, 0o444);
    write(&target.join("x/app"), "app");
    fs::set_permissions(target.join("x"), fs::Permissions::from_mode(0o555)).unwrap();

    let second = graft(&[
        target.to_str().unwrap(),
        d2.to_str().unwrap(),
        d1.to_str().unwrap(),
    ]);
    assert!(second.status.success(), "{second:?}");
    assert!(!target.join("x/f").exists());
    assert_eq!(read(&target.join("x/app")), "app");
    assert_eq!(mode_of(&target.join("x")), 0o555);
}

#[test]
fn a_dropped_dir_that_stays_for_the_apps_files_leaves_nothing_pending() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    for tree in [&target, &base] {
        write(&tree.join("d/sub/managed.txt"), "m");
        write(&tree.join("keep.txt"), "k");
    }
    write(&target.join("d/sub/app.txt"), "app");
    write(&desired.join("keep.txt"), "k");
    fs::set_permissions(target.join("d"), fs::Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(base.join("d"), fs::Permissions::from_mode(0o750)).unwrap();
    let args = [
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ];

    let out = graft(&[&["--diff"][..], &args].concat());
    assert!(out.status.success(), "{out:?}");
    let diff = String::from_utf8(out.stdout).unwrap();
    assert_eq!(diff.lines().count(), 1, "{diff}");
    assert!(diff.starts_with("- d/sub/managed.txt = "), "{diff}");
    assert!(!target.join("d/sub/managed.txt").exists());
    assert_eq!(read(&target.join("d/sub/app.txt")), "app");
    assert_eq!(mode_of(&target.join("d")), 0o750);

    let out = graft(&[&["--check", "--diff"][..], &args].concat());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}

#[test]
fn empty_declared_dir_is_created() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::create_dir_all(desired.join("emptydir")).unwrap();
    write(&desired.join("a.txt"), "hi");

    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert!(target.join("emptydir").is_dir());
    // And re-applying is a no-op.
    let out = graft(&[
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn empty_declared_dir_is_prunable() {
    // In the reserved-key representation a directory carries an attributes leaf
    // under an empty-string key, so even an *empty* declared directory has a
    // managed leaf path -- which means it can be pruned when dropped (unlike the
    // map-metadata design, where an empty directory had no leaf path and stuck).
    let fx = Fixture::tree();
    let target = fx.target();
    let d1 = fx.dir().join("d1");
    let d2 = fx.dir().join("d2");
    fs::create_dir_all(d1.join("sub")).unwrap(); // d1 declares an empty dir `sub`
    fs::create_dir_all(&d2).unwrap(); // d2 drops it

    assert!(graft(&[target.to_str().unwrap(), d1.to_str().unwrap()])
        .status
        .success());
    assert!(target.join("sub").is_dir());

    // Re-apply with d1 as BASE and d2 (which drops `sub`) as DESIRED.
    assert!(graft(&[
        "--base",
        d1.to_str().unwrap(),
        target.to_str().unwrap(),
        d2.to_str().unwrap(),
    ])
    .status
    .success());
    assert!(!target.join("sub").exists());
}

#[test]
fn apply_is_idempotent() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("a/b.txt"), "x");
    write(&desired.join("c.txt"), "y");

    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    let inode = fs::metadata(target.join("c.txt")).unwrap().ino();
    // Second apply changes nothing on disk.
    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(fs::metadata(target.join("c.txt")).unwrap().ino(), inode);
}

#[test]
fn manage_root_reconciles_the_target_root_mode() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    fs::create_dir(&desired).unwrap();
    fs::set_permissions(&desired, fs::Permissions::from_mode(0o751)).unwrap();
    write(&desired.join("f.txt"), "x");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();

    // Without the flag, the target root keeps its 0700.
    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(mode_of(&target), 0o700);

    // With --manage-root, the target root is reconciled to the source root's 0751.
    assert!(graft(&[
        "--manage-root",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ])
    .status
    .success());
    assert_eq!(mode_of(&target), 0o751);
}

#[test]
fn diff_reports_directory_mode_change() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    // Identical file in both; only the subdirectory's own mode differs.
    write(&desired.join("d/f.txt"), "x");
    fs::set_permissions(desired.join("d"), fs::Permissions::from_mode(0o700)).unwrap();
    write(&target.join("d/f.txt"), "x");
    fs::set_permissions(target.join("d"), fs::Permissions::from_mode(0o755)).unwrap();

    let out = graft(&[
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3)); // metadata drift is pending
    let diff = String::from_utf8(out.stdout).unwrap();
    // The directory's own mode change must appear in the diff.
    assert!(
        diff.contains("d/") && diff.contains("0755") && diff.contains("0700"),
        "diff was: {diff:?}"
    );
}

#[test]
fn diff_labels_a_bracketed_directory_with_its_separator() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("d/[x]/f.txt"), "x");
    fs::set_permissions(desired.join("d/[x]"), fs::Permissions::from_mode(0o700)).unwrap();
    write(&target.join("d/[x]/f.txt"), "x");
    fs::set_permissions(target.join("d/[x]"), fs::Permissions::from_mode(0o755)).unwrap();

    let out = graft(&[
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3));
    let diff = String::from_utf8(out.stdout).unwrap();
    assert!(diff.starts_with("~ d/[x]/: "), "diff was: {diff:?}");
}

#[test]
fn diff_quotes_a_name_holding_a_space_but_not_the_separator_after_it() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("d/my dir/f.txt"), "x");
    write(&desired.join("my file"), "x");
    fs::set_permissions(desired.join("d/my dir"), fs::Permissions::from_mode(0o700)).unwrap();
    write(&target.join("d/my dir/f.txt"), "x");
    fs::set_permissions(target.join("d/my dir"), fs::Permissions::from_mode(0o755)).unwrap();

    let out = graft(&[
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3));
    let diff = String::from_utf8(out.stdout).unwrap();
    assert!(diff.starts_with("~ d/\"my dir\"/: "), "diff was: {diff:?}");
    assert!(
        diff.contains("\n+ \"my file\" = file("),
        "diff was: {diff:?}"
    );
}

#[test]
fn diff_reports_root_mode_change_with_manage_root() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("f.txt"), "x");
    fs::set_permissions(&desired, fs::Permissions::from_mode(0o755)).unwrap();
    write(&target.join("f.txt"), "x");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();

    let out = graft(&[
        "--manage-root",
        "--diff",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(3));
    let diff = String::from_utf8(out.stdout).unwrap();
    assert!(
        diff.contains("0755") && diff.contains("0700"),
        "diff was: {diff:?}"
    );
}

#[test]
fn no_owner_applies_without_managing_ownership() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&desired.join("f.txt"), "hi");

    let out = graft(&[
        "--no-owner",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(read(&target.join("f.txt")), "hi");
    // Re-run is a no-op (owner isn't part of the identity, so no spurious change).
    let check = graft(&[
        "--no-owner",
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(check.status.code(), Some(0));
}

#[test]
fn ownership_is_part_of_a_diff_unless_no_owner() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("f.txt"), "old");
    write(&desired.join("f.txt"), "new");
    let meta = fs::metadata(target.join("f.txt")).unwrap();
    let owner = format!("{}:{}", meta.uid(), meta.gid());

    let diff_of = |flags: &[&str]| {
        let mut args = flags.to_vec();
        args.extend([
            "--diff",
            "--check",
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
        ]);
        let out = graft(&args);
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let managed = diff_of(&[]);
    assert!(managed.contains(&owner), "diff was: {managed:?}");
    let unmanaged = diff_of(&["--no-owner"]);
    assert!(!unmanaged.contains(&owner), "diff was: {unmanaged:?}");
}

/// Whether `dir`'s filesystem keeps `case-probe` and `CASE-PROBE` apart, found
/// independently of config-graft.
fn keeps_case_apart(dir: &Path) -> bool {
    let probe = dir.join("case-probe");
    fs::write(&probe, "").unwrap();
    let apart = !dir.join("CASE-PROBE").exists();
    fs::remove_file(probe).unwrap();
    apart
}

#[test]
fn new_names_the_filesystem_stores_as_one_file_are_refused_while_writing() {
    let fx = Fixture::tree();
    let desired = fx.desired();
    write(&desired.join("Foo"), "1");
    write(&desired.join("foo"), "2");
    // DESIRED can hold both only on a filesystem that keeps case apart.
    if fs::read_dir(&desired).unwrap().count() < 2 {
        eprintln!(
            "skipping new_names_the_filesystem_stores_as_one_file_are_refused_while_writing: \
             case-insensitive FS"
        );
        return;
    }
    // The refusal needs TARGET on a filesystem that folds what DESIRED's keeps
    // apart: run with TMPDIR on a case-sensitive volume on macOS, where cargo's
    // own temp dir stays on the default case-insensitive one.
    let target_dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let target = target_dir.path().join("target");
    fs::create_dir(&target).unwrap();
    let apart = keeps_case_apart(&target);

    let check = graft(&[
        "--check",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert_eq!(check.status.code(), Some(3), "{check:?}");
    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    let written = fs::read_dir(&target).unwrap().count();
    if apart {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(read(&target.join("Foo")), "1");
        assert_eq!(read(&target.join("foo")), "2");
    } else {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("would be one file"), "got: {err}");
        assert_eq!(written, 1);
        assert_eq!(read(&target.join("Foo")), "1");
    }
}

/// TARGET holding `foo` and DESIRED declaring `Foo`: only the case differs.
fn case_only_trees(fx: &Fixture) -> (std::path::PathBuf, std::path::PathBuf) {
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("foo"), "A");
    write(&desired.join("Foo"), "B");
    (target, desired)
}

#[test]
fn existing_entry_under_another_spelling_follows_the_target_filesystem() {
    let fx = Fixture::tree();
    let (target, desired) = case_only_trees(&fx);
    let apart = keeps_case_apart(fx.dir());

    if apart {
        let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(read(&target.join("foo")), "A");
        assert_eq!(read(&target.join("Foo")), "B");
        let check = graft(&[
            "--check",
            target.to_str().unwrap(),
            desired.to_str().unwrap(),
        ]);
        assert_eq!(check.status.code(), Some(0), "{check:?}");
        return;
    }
    for extra in ["--diff", "--check"] {
        let out = graft(&[extra, target.to_str().unwrap(), desired.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(1), "{extra}: {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("\"Foo\"") && err.contains("\"foo\""),
            "got: {err}"
        );
        assert!(err.contains("would be one file"), "got: {err}");
    }
    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(read(&target.join("foo")), "A");
    assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
}

#[test]
fn existing_entry_under_another_spelling_in_a_subdirectory_names_it() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("sub/bar"), "A");
    write(&desired.join("sub/Bar"), "B");
    if keeps_case_apart(fx.dir()) {
        eprintln!(
            "skipping existing_entry_under_another_spelling_in_a_subdirectory_names_it: \
             case-sensitive FS"
        );
        return;
    }

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    let sub = target.join("sub");
    assert!(err.contains("would be one file"), "got: {err}");
    assert!(err.contains(sub.to_str().unwrap()), "got: {err}");
}

#[test]
fn case_only_rename_never_deletes_the_file() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&target.join("foo"), "A");
    write(&base.join("foo"), "A");
    write(&desired.join("Foo"), "A");
    let apart = keeps_case_apart(fx.dir());

    let out = graft(&[
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    let names: Vec<_> = fs::read_dir(&target)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    if apart {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(names, ["Foo"]);
    } else {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("would be one file"));
        assert_eq!(names, ["foo"]);
    }
    assert_eq!(read(&target.join("Foo")), "A");
}

#[test]
fn unicode_normalization_pair_follows_the_target_filesystem() {
    // Assumes APFS or a byte-exact filesystem: HFS+ stores names as NFD, so DESIRED
    // would read back already matching TARGET.
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    let acute = char::from_u32(0x301).unwrap();
    let decomposed = format!("cafe{acute}");
    let composed = String::from_iter(['c', 'a', 'f', char::from_u32(0xe9).unwrap()]);
    write(&target.join(&decomposed), "A");
    write(&desired.join(&composed), "B");
    let one_file = target.join(&composed).exists();

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    if one_file {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("would be one file"));
        assert_eq!(read(&target.join(&decomposed)), "A");
    } else {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(read(&target.join(&composed)), "B");
    }
}

#[test]
fn refuses_excessively_deep_tree() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    let mut p = desired.clone();
    for _ in 0..150 {
        p = p.join("d"); // deeper than MAX_TREE_DEPTH
    }
    fs::create_dir_all(&p).unwrap();
    fs::write(p.join("f.txt"), "x").unwrap();

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{out:?}"); // clean error, not a crash
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("deep"), "got: {err}");
}

#[test]
fn a_leftover_temp_file_is_no_entry_of_its_directory() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&base.join("dropped/f"), "x");
    write(&base.join("replaced/f"), "x");
    write(&desired.join("replaced"), "now a file");
    for dir in ["dropped", "replaced"] {
        write(&target.join(dir).join("f"), "x");
        write(&target.join(dir).join(".config-graft-tmp.a1B2c3"), "junk");
    }

    let out = graft(&[
        "--diff",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    let diff = String::from_utf8(out.stdout).unwrap();
    assert!(!diff.contains(".config-graft-tmp."), "{diff}");
    assert!(!target.join("dropped").exists());
    assert_eq!(read(&target.join("replaced")), "now a file");
}

// --- Characterization tests: documented limitations, locked so they don't change
// silently (see SPEC 10). ---

#[test]
fn hardlink_is_broken_on_rewrite() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("a"), "old");
    fs::hard_link(target.join("a"), target.join("b")).unwrap(); // a and b share an inode
    write(&desired.join("a"), "new");
    write(&desired.join("b"), "old"); // b unchanged

    assert!(
        graft(&[target.to_str().unwrap(), desired.to_str().unwrap()])
            .status
            .success()
    );
    // Rewriting `a` (temp + rename) gives it a fresh inode; the hardlink is broken
    // and `b` keeps the old content. Hardlinks are not preserved (documented).
    assert_eq!(read(&target.join("a")), "new");
    assert_eq!(read(&target.join("b")), "old");
    assert_ne!(
        fs::metadata(target.join("a")).unwrap().ino(),
        fs::metadata(target.join("b")).unwrap().ino()
    );
}

/// Write `path` and take every permission away, returning whether that stops this
/// user reading it (it doesn't for root, which then can't exercise the case).
fn write_unreadable(path: &Path, contents: &str) -> bool {
    write(path, contents);
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    fs::read(path).is_err()
}

#[test]
fn an_unreadable_app_file_does_not_block_a_run() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    if !write_unreadable(&target.join("app/app.lock"), "lock") {
        eprintln!("skipping an_unreadable_app_file_does_not_block_a_run: perms not enforced");
        return;
    }
    write(&target.join("a.txt"), "old");
    write(&desired.join("a.txt"), "new");
    write(&desired.join("app/managed.txt"), "m");
    let paths = [target.to_str().unwrap(), desired.to_str().unwrap()];

    let check = graft(&[&["--check"], &paths[..]].concat());
    assert_eq!(check.status.code(), Some(3), "{check:?}");
    let out = graft(&paths);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(read(&target.join("a.txt")), "new");
    assert_eq!(read(&target.join("app/managed.txt")), "m");
    assert_eq!(mode_of(&target.join("app/app.lock")), 0o000);
    assert!(graft(&[&["--check"], &paths[..]].concat()).status.success());
}

#[test]
fn an_unreadable_managed_file_refuses_the_run() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    // Managed through DESIRED: its contents decide whether it is rewritten.
    if !write_unreadable(&target.join("wanted.txt"), "old") {
        eprintln!("skipping an_unreadable_managed_file_refuses_the_run: perms not enforced");
        return;
    }
    write(&desired.join("wanted.txt"), "new");
    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let wanted = target.join("wanted.txt");
    let refusal = format!("reading {}: Permission denied", wanted.display());
    assert!(String::from_utf8_lossy(&out.stderr).contains(&refusal));

    // Managed through BASE alone: its contents decide whether it is pruned.
    fs::set_permissions(target.join("wanted.txt"), fs::Permissions::from_mode(0o644)).unwrap();
    write_unreadable(&target.join("dropped.txt"), "d");
    write(&base.join("dropped.txt"), "d");
    write(&base.join("wanted.txt"), "new");
    let out = graft(&[
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("dropped.txt"));
    assert_eq!(read(&target.join("wanted.txt")), "old");

    // Without pruning, BASE's contents decide nothing, so the file isn't read.
    let out = graft(&[
        "--no-prune",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(read(&target.join("wanted.txt")), "new");
    assert_eq!(mode_of(&target.join("dropped.txt")), 0o000);
}

/// A BASE the run sets aside decides nothing, so a file only it names is not
/// opened in TARGET either: unreadable there, it is kept rather than refusing
/// the run.
#[test]
fn a_file_only_an_unusable_base_names_is_not_read() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    if !write_unreadable(&target.join("dropped.txt"), "d") {
        eprintln!("skipping a_file_only_an_unusable_base_names_is_not_read: perms not enforced");
        return;
    }
    write(&base.join("dropped.txt"), "d");
    write_unreadable(&base.join("locked"), "l");
    write(&desired.join("wanted.txt"), "new");

    let out = graft(&[
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("config-graft: warning: BASE cannot be used"),
        "{stderr}"
    );
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert_eq!(read(&target.join("wanted.txt")), "new");
    assert_eq!(mode_of(&target.join("dropped.txt")), 0o000);
}

#[test]
fn eacces_mid_walk_refuses_whole_run() {
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("readable.txt"), "x");
    let locked = target.join("locked");
    fs::create_dir(&locked).unwrap();
    write(&locked.join("secret.txt"), "s");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    write(&desired.join("a.txt"), "hi");

    if fs::read_dir(&locked).is_ok() {
        // Permissions not enforced (running as root); can't exercise EACCES.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        eprintln!("skipping eacces_mid_walk_refuses_whole_run: perms not enforced");
        return;
    }

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap(); // for cleanup
                                                                              // One unreadable directory aborts the whole run (fail-closed, no partial apply).
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!target.join("a.txt").exists());
}

// --- xattr preservation is skipped when there is nothing (or nothing on-file) to
// preserve: a first write of a brand-new target, and a symlink target replaced by a
// regular file (whose link-target xattrs must not be grafted on). ---

/// Best-effort xattr helper hung off `Path`, mirroring the private `PathExt`
/// convention in `src/format/directory.rs`.
trait PathXattrExt {
    /// Best-effort xattr set; returns false if the filesystem doesn't support it
    /// (e.g. tmpfs without user-xattr support), so the test can skip rather than
    /// fail.
    fn try_set_xattr(&self, name: &str, value: &[u8]) -> bool;
}

impl PathXattrExt for Path {
    fn try_set_xattr(&self, name: &str, value: &[u8]) -> bool {
        xattr::set(self, name, value).is_ok()
    }
}

#[test]
fn first_write_of_new_file_preserves_no_xattrs() {
    // A first-time write has no existing `dest`, so the out-of-scope xattr
    // preservation block is skipped entirely (no wasted ENOENT `xattr::list`). The
    // observable effect: the freshly written file carries no grafted xattrs.
    let fx = Fixture::tree();
    let target = fx.target(); // does not exist yet
    let desired = fx.desired();
    write(&desired.join("new.txt"), "fresh");

    // `--xattrs none` puts every xattr out of scope, exercising the preservation
    // path -- which must still be a no-op here because `dest` did not exist.
    let out = graft(&[
        "--xattrs",
        "none",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    let written = target.join("new.txt");
    assert_eq!(read(&written), "fresh");
    // Nothing was grafted (there was no source of xattrs to begin with).
    let names: Vec<_> = xattr::list(&written)
        .map(|n| n.filter_map(|x| x.to_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    assert!(names.is_empty(), "unexpected xattrs on new file: {names:?}");
}

#[test]
fn replacing_symlink_does_not_graft_link_target_xattrs() {
    // When a symlink target is replaced by a regular file under `--xattrs none`
    // (every xattr out of scope, so preservation runs), we must read the *link's*
    // own xattrs -- not the link target's. Reading through the symlink would copy an
    // unrelated file's xattrs onto the new file.
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());

    // A real file the symlink points at, carrying an out-of-scope xattr.
    let pointee = fx.dir().join("pointee");
    fs::write(&pointee, "pointee").unwrap();
    if !pointee.try_set_xattr("user.graft_test", b"leak") {
        eprintln!(
            "skipping replacing_symlink_does_not_graft_link_target_xattrs: xattrs unsupported"
        );
        return;
    }

    // Target currently holds `link` as a symlink to `pointee`; desired wants a
    // regular file there instead (a symlink -> file type change).
    fs::create_dir_all(&target).unwrap();
    symlink(&pointee, target.join("link")).unwrap();
    write(&desired.join("link"), "replaced");

    let out = graft(&[
        "--xattrs",
        "none",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");

    let written = target.join("link");
    // The symlink was replaced by the regular file...
    assert!(!fs::symlink_metadata(&written)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(read(&written), "replaced");
    // ...and the pointee's xattr was NOT grafted onto it.
    assert_eq!(xattr::get(&written, "user.graft_test").unwrap(), None);
    // The pointee keeps its own xattr (untouched).
    assert_eq!(
        xattr::get(&pointee, "user.graft_test").unwrap().as_deref(),
        Some(b"leak".as_slice())
    );
}

#[test]
fn reads_a_tree_nested_exactly_to_the_depth_limit() {
    // `refuses_excessively_deep_tree` shows a tree far past the limit is refused;
    // this pins the boundary itself, 100 directories deep.
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    let mut deepest = desired.clone();
    for _ in 0..100 {
        deepest = deepest.join("d");
    }
    write(&deepest.join("f.txt"), "x");

    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");

    write(&deepest.join("d").join("f.txt"), "x");
    let out = graft(&[target.to_str().unwrap(), desired.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("deep"), "got: {err}");
}

#[test]
fn applying_directory_attributes_keeps_an_out_of_scope_xattr() {
    // A directory is never rewritten: its attributes are applied in place, so an
    // xattr `--xattrs safe` leaves out of scope must survive that.
    let fx = Fixture::tree();
    let (target, desired) = (fx.target(), fx.desired());
    write(&target.join("sub").join("f.txt"), "same");
    write(&desired.join("sub").join("f.txt"), "same");
    let on_target = target.join("sub");
    if !on_target.try_set_xattr("com.apple.cg_keep", b"k")
        || !desired.join("sub").try_set_xattr("user.cg_want", b"w")
    {
        eprintln!(
            "skipping applying_directory_attributes_keeps_an_out_of_scope_xattr: xattrs unsupported"
        );
        return;
    }

    let out = graft(&[
        "--xattrs",
        "safe",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        xattr::get(&on_target, "user.cg_want").unwrap().as_deref(),
        Some(b"w".as_slice())
    );
    assert_eq!(
        xattr::get(&on_target, "com.apple.cg_keep")
            .unwrap()
            .as_deref(),
        Some(b"k".as_slice())
    );
}

/// A tree whose file `m` has extended attributes that cannot be listed, between `a` and
/// `z`, and a BASE that also holds `dropped`. `None` where no ACL can be set: Nix's build
/// sandbox forbids Apple's `chmod`.
#[cfg(target_os = "macos")]
fn tree_with_unlistable_xattrs(desired_m: &str) -> Option<Fixture> {
    let fx = Fixture::tree();
    for name in ["a", "m", "z", "dropped"] {
        write(&fx.target().join(name), "old");
        write(&fx.base().join(name), "old");
    }
    for (name, text) in [("a", "new"), ("m", desired_m), ("z", "new")] {
        write(&fx.desired().join(name), text);
    }
    let denied = std::process::Command::new("/bin/chmod")
        .args(["+a", "everyone deny readextattr"])
        .arg(fx.target().join("m"))
        .status();
    match denied {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("skipping a test of unlistable xattrs: may not run /bin/chmod");
            None
        }
        ran => {
            assert!(ran.unwrap().success());
            Some(fx)
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn unlistable_xattrs_of_a_file_to_rewrite_refuse_before_any_write() {
    let Some(fx) = tree_with_unlistable_xattrs("new") else {
        return;
    };
    let (target, base, desired) = (fx.target(), fx.base(), fx.desired());
    let paths = [&target, &desired].map(|p| p.to_str().unwrap());
    let run = ["--xattrs", "none", "--base", base.to_str().unwrap()];

    for mode in [&["--check"][..], &[]] {
        let out = graft(&[mode, &run, &paths].concat());
        assert_eq!(out.status.code(), Some(1), "{mode:?}: {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(target.join("m").to_str().unwrap()), "{err}");
        for name in ["a", "m", "z", "dropped"] {
            let held = fs::read_to_string(target.join(name)).unwrap();
            assert_eq!(held, "old", "{mode:?} wrote {name}");
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn unlistable_xattrs_of_an_unchanged_file_refuse_nothing() {
    let Some(fx) = tree_with_unlistable_xattrs("old") else {
        return;
    };
    let (target, base, desired) = (fx.target(), fx.base(), fx.desired());
    let out = graft(&[
        "--xattrs",
        "none",
        "--base",
        base.to_str().unwrap(),
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read_to_string(target.join("a")).unwrap(), "new");
    assert_eq!(fs::read_to_string(target.join("m")).unwrap(), "old");
    assert!(!target.join("dropped").exists());
}

#[test]
fn help_shows_the_xattrs_default() {
    let out = graft(&["-h"]);
    assert!(out.status.success());
    let help = String::from_utf8_lossy(&out.stdout);
    let line = help
        .lines()
        .find(|line| line.trim_start().starts_with("--xattrs"))
        .expect("--xattrs is in directory -h");
    assert!(line.contains("[default: all]"), "got: {line}");
}

#[test]
fn a_base_that_is_not_a_directory_disables_pruning_and_says_so() {
    let fx = Fixture::tree();
    let (target, desired, base) = (fx.target(), fx.desired(), fx.base());
    write(&target.join("dropped.txt"), "managed");
    write(&desired.join("kept.txt"), "managed");
    write(&base, "a file, not a tree");

    let out = graft(&[
        "--no-owner",
        target.to_str().unwrap(),
        desired.to_str().unwrap(),
        base.to_str().unwrap(),
    ]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(read(&target.join("dropped.txt")), "managed");
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        format!(
            "config-graft: warning: BASE cannot be used, so this run reconciles without \
             it and prunes nothing: not a directory: {}\n",
            base.display()
        )
    );
}
