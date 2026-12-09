//! The run sequence every backend shares: the retry loop that repeats a pass while
//! TARGET changes under it, and what a pass does with its result.

use std::path::Path;

use crate::error::{Error, Outcome};
use crate::value::Leaf;
use crate::warning::{emit, DiagnosticPath, Warning, WarningKind};
use crate::write::WriteOutcome;

/// How many times a run reconciles before giving up on a TARGET that changes under
/// every write. One retry covers an app saving once in the window and a second a
/// save in two steps; a target still changing after that is being written
/// continuously, and racing it longer only widens the window.
const PASSES: usize = 3;

/// How one reconcile pass ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Pass {
    Done(Outcome),
    /// TARGET changed before the write could replace it; nothing was written.
    TargetChanged,
    /// TARGET was vacant after an earlier pass saw content, so the pass was not run.
    TargetEmptied,
}

/// What a run does with its result, settled from the flags before it starts.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Disposition {
    /// Write TARGET when the result would change it.
    Apply,
    /// `--check`: write nothing, and exit 3 when the result would change TARGET.
    Check,
    /// `--stdout`: print the result instead of writing TARGET. With `check`
    /// (`--check` as well), still exit 3 when the result would change TARGET.
    Stdout { check: bool },
}

/// End a pass by delivering its result as `disposition` asks. `changed` is whether
/// applying the result would change TARGET; `print` writes it to stdout and `write`
/// applies it, each called only when the disposition asks for it.
///
/// Neither `--check` nor `--stdout` writes TARGET, so neither can find it changed
/// under the write; only [`Disposition::Apply`] can end in [`Pass::TargetChanged`].
pub(crate) fn deliver(
    disposition: Disposition,
    changed: bool,
    print: impl FnOnce() -> Result<(), Error>,
    write: impl FnOnce() -> Result<WriteOutcome, Error>,
) -> Result<Pass, Error> {
    let pending = |check: bool| {
        if check && changed {
            Outcome::WouldChange
        } else {
            Outcome::Applied
        }
    };
    match disposition {
        Disposition::Stdout { check } => {
            print()?;
            Ok(Pass::Done(pending(check)))
        }
        Disposition::Check => Ok(Pass::Done(pending(true))),
        Disposition::Apply => {
            if changed && write()? == WriteOutcome::TargetChanged {
                return Ok(Pass::TargetChanged);
            }
            Ok(Pass::Done(Outcome::Applied))
        }
    }
}

/// Run each pass with `run_pass` over a fresh read of `target`'s bytes from
/// `read_target_bytes`, until one ends the run.
///
/// A pass whose write finds TARGET changed since it was read starts over from the
/// new contents, for up to [`PASSES`] passes in all, then refuses. A later pass
/// that finds TARGET vacant after an earlier one saw it hold something writes
/// nothing and counts as another change: that is an app caught between truncating
/// its file and refilling it, and reconciling it as a first apply would write
/// DESIRED alone over every key the app owns. Such a pass does no work, so the next
/// follows at once and usually ends the same way.
///
/// Each pass that does not end the run is reported as a warning rendered with `sep`.
/// `L` is the backend's leaf type, which [`Warning`] is generic over.
pub(crate) fn run_passes<L: Leaf, T>(
    target: &Path,
    sep: &str,
    mut read_target_bytes: impl FnMut() -> Result<T, Error>,
    is_vacant: impl Fn(&T) -> bool,
    mut run_pass: impl FnMut(T) -> Result<Pass, Error>,
) -> Result<Outcome, Error> {
    let mut seen_content = false;
    for pass in 1..=PASSES {
        let target_bytes = read_target_bytes()?;
        let vacant = is_vacant(&target_bytes);
        let ended = if seen_content && vacant {
            Pass::TargetEmptied
        } else {
            run_pass(target_bytes)?
        };
        seen_content |= !vacant;
        let file = target.to_path_buf();
        let kind = match ended {
            Pass::Done(outcome) => return Ok(outcome),
            Pass::TargetChanged => WarningKind::TargetChanged {
                file,
                pass,
                passes: PASSES,
            },
            Pass::TargetEmptied => WarningKind::TargetEmptied {
                file,
                pass,
                passes: PASSES,
            },
        };
        emit::<L>(
            &[Warning {
                path: DiagnosticPath::new(),
                kind,
            }],
            sep,
        );
    }
    Err(Error::TargetKeptChanging {
        path: target.to_path_buf(),
        passes: PASSES,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    use clap::Parser;
    use serde_json::{json, Value};

    use super::{deliver, run_passes, Disposition, Pass};
    use crate::backend::{Backend, ByteBackend};
    use crate::error::{Error, Outcome};
    use crate::format::json::JsonLeaf;
    use crate::format::Json;
    use crate::write::WriteOutcome;
    use crate::{Cli, Command, RunArgs};

    type JsonBackend = ByteBackend<Json>;

    /// What the app's save does to the file TARGET resolves to.
    #[derive(Clone, Copy)]
    enum Save {
        NewValue,
        /// A new file holding the same bytes, renamed into its place.
        SameBytes,
        /// The first half of a save that truncates the file, then refills it.
        Truncate,
    }

    impl Save {
        /// Make this save to `target` as the run's `pass`th pass starts.
        fn to(self, target: &Path, pass: usize) {
            let saved = fs::canonicalize(target).unwrap();
            match self {
                Save::NewValue => fs::write(&saved, format!("{{\"app\": {pass}}}\n")).unwrap(),
                Save::SameBytes => {
                    let replacement = saved.with_extension("app-save");
                    fs::copy(&saved, &replacement).unwrap();
                    fs::rename(&replacement, &saved).unwrap();
                }
                Save::Truncate => fs::write(&saved, "").unwrap(),
            }
        }
    }

    /// How a raced run ended, and how many reads of TARGET and passes it took.
    struct Race {
        outcome: Result<Outcome, Error>,
        reads: usize,
        passes: usize,
    }

    /// A `json` run over a TARGET holding `{"app": 0}` and a DESIRED that manages one
    /// key, with the app set to make `saves` saves of kind `save`.
    fn race(saves: usize, save: Save) -> (tempfile::TempDir, PathBuf, Race) {
        race_from(Some("{\"app\": 0}\n"), saves, save)
    }

    /// [`race`] over a TARGET holding `initial` (`None`: no file).
    fn race_from(
        initial: Option<&str>,
        saves: usize,
        save: Save,
    ) -> (tempfile::TempDir, PathBuf, Race) {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("t.json");
        if let Some(initial) = initial {
            fs::write(&target, initial).unwrap();
        }
        let race = drive(dir.path(), &target, &[], saves, save);
        (dir, target, race)
    }

    /// The JSON backend's own passes under [`run_passes`], with the app saving TARGET
    /// at the start of each of the first `saves` passes, once the pass has read it.
    /// A pass reads TARGET only through those bytes, so for a pass that reaches its
    /// write the save meets the re-read before the rename exactly as one landing
    /// just before it would; a pass with nothing to change never notices it.
    fn drive(dir: &Path, target: &Path, flags: &[&str], saves: usize, save: Save) -> Race {
        let desired = dir.join("d.json");
        fs::write(&desired, "{\"managed\": true}\n").unwrap();
        let mut argv = vec!["config-graft".into(), "json".into()];
        argv.extend(flags.iter().map(Into::into));
        argv.push(target.as_os_str().to_owned());
        argv.push(desired.as_os_str().to_owned());
        let Command::Json(json) = Cli::parse_from::<_, std::ffi::OsString>(argv).command else {
            unreachable!("parsed as the json subcommand")
        };
        let args = RunArgs::json(json);

        let (mut reads, mut passes) = (0, 0);
        let outcome = run_passes::<JsonLeaf, _>(
            &args.target,
            JsonBackend::PATH_SEP,
            || {
                reads += 1;
                JsonBackend::read_target_bytes(&args)
            },
            JsonBackend::is_vacant,
            |target_bytes| {
                passes += 1;
                if passes <= saves {
                    save.to(&args.target, passes);
                }
                JsonBackend::pass(&args, target_bytes)
            },
        );
        Race {
            outcome,
            reads,
            passes,
        }
    }

    fn json_at(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_save_during_the_write_is_reconciled_rather_than_lost() {
        let (dir, target, race) = race(2, Save::NewValue);

        assert_eq!(race.outcome.unwrap(), Outcome::Applied);
        assert_eq!(race.passes, 3);
        assert_eq!(json_at(&target), json!({"app": 2, "managed": true}));
        assert_eq!(names(dir.path()), ["d.json", "t.json"]);
    }

    #[test]
    fn an_app_that_keeps_saving_is_refused_after_the_last_pass() {
        let (dir, target, race) = race(usize::MAX, Save::NewValue);

        assert!(
            matches!(
                race.outcome,
                Err(Error::TargetKeptChanging { passes: 3, .. })
            ),
            "{:?}",
            race.outcome
        );
        assert_eq!(race.passes, 3);
        assert_eq!(json_at(&target), json!({"app": 3}));
        assert_eq!(names(dir.path()), ["d.json", "t.json"]);
    }

    #[test]
    fn a_new_file_holding_the_same_bytes_is_not_a_change() {
        let (_dir, target, race) = race(1, Save::SameBytes);

        assert_eq!(race.outcome.unwrap(), Outcome::Applied);
        assert_eq!(race.passes, 1);
        assert_eq!(json_at(&target), json!({"app": 0, "managed": true}));
    }

    #[test]
    fn a_save_to_the_file_a_followed_link_names_is_reconciled_too() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.json");
        let link = dir.path().join("t.json");
        fs::write(&real, "{\"app\": 0}\n").unwrap();
        symlink("real.json", &link).unwrap();

        let race = drive(dir.path(), &link, &["--follow-symlinks"], 1, Save::NewValue);

        assert_eq!(race.outcome.unwrap(), Outcome::Applied);
        assert_eq!(race.passes, 2);
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(json_at(&real), json!({"app": 1, "managed": true}));
        assert_eq!(names(dir.path()), ["d.json", "real.json", "t.json"]);
    }

    #[test]
    fn a_target_caught_mid_save_empty_is_not_reconciled_as_a_first_apply() {
        let (dir, target, race) = race(1, Save::Truncate);

        assert!(
            matches!(
                race.outcome,
                Err(Error::TargetKeptChanging { passes: 3, .. })
            ),
            "{:?}",
            race.outcome
        );
        assert_eq!(race.passes, 1);
        assert_eq!(race.reads, 3);
        assert_eq!(fs::read(&target).unwrap(), b"");
        assert_eq!(names(dir.path()), ["d.json", "t.json"]);
    }

    #[test]
    fn a_target_vacant_from_the_start_is_a_first_apply_in_one_pass() {
        for initial in [None, Some(""), Some("\n")] {
            let (_dir, target, race) = race_from(initial, 0, Save::NewValue);

            assert_eq!(race.outcome.unwrap(), Outcome::Applied, "{initial:?}");
            assert_eq!(race.reads, 1, "{initial:?}");
            assert_eq!(json_at(&target), json!({"managed": true}), "{initial:?}");
        }
    }

    /// The race of `a_target_caught_mid_save_empty_is_not_reconciled_as_a_first_apply`
    /// through `Backend::run` itself, rather than closures standing in for its
    /// wiring. DESIRED is a FIFO, which a pass opens after reading TARGET's bytes.
    /// Once the first pass opens it, the app empties TARGET and unlinks DESIRED
    /// before writing anything into the FIFO, so a run that dropped the backend's
    /// vacancy check would run a second pass and find DESIRED gone.
    #[test]
    fn a_run_never_reconciles_a_target_emptied_under_it_as_a_first_apply() {
        use std::io::Write as _;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("t.json");
        fs::write(&target, "{\"app\": 0}\n").unwrap();
        let desired = dir.path().join("d.json");
        let made = std::process::Command::new("mkfifo")
            .arg(&desired)
            .status()
            .unwrap();
        assert!(made.success());

        let app = {
            let (target, desired) = (target.clone(), desired.clone());
            std::thread::spawn(move || {
                let mut pipe = fs::OpenOptions::new().write(true).open(&desired).unwrap();
                fs::write(&target, "").unwrap();
                fs::remove_file(&desired).unwrap();
                pipe.write_all(b"{\"managed\": true}\n").unwrap();
            })
        };
        let argv = ["config-graft", "json"]
            .map(std::ffi::OsString::from)
            .into_iter()
            .chain([target.clone().into(), desired.into()]);
        let Command::Json(json) = Cli::parse_from(argv).command else {
            unreachable!("parsed as the json subcommand")
        };
        let outcome = JsonBackend::run(&RunArgs::json(json));

        assert!(
            matches!(outcome, Err(Error::TargetKeptChanging { passes: 3, .. })),
            "{outcome:?}"
        );
        assert_eq!(fs::read(&target).unwrap(), b"");
        app.join().unwrap();
    }

    /// How a pass delivered under `disposition` ended, and whether it printed and
    /// whether it wrote.
    fn delivered(
        disposition: Disposition,
        changed: bool,
        write: WriteOutcome,
    ) -> (Pass, bool, bool) {
        let (printed, wrote) = (std::cell::Cell::new(false), std::cell::Cell::new(false));
        let pass = deliver(
            disposition,
            changed,
            || {
                printed.set(true);
                Ok(())
            },
            || {
                wrote.set(true);
                Ok(write)
            },
        )
        .unwrap();
        (pass, printed.get(), wrote.get())
    }

    #[test]
    fn each_disposition_prints_or_writes_only_what_it_asks_for() {
        use Disposition::{Apply, Check, Stdout};
        use Outcome::{Applied, WouldChange};
        use Pass::Done;
        use WriteOutcome::Written;
        let cases = [
            (Apply, false, Written(None), (Done(Applied), false, false)),
            (Apply, true, Written(None), (Done(Applied), false, true)),
            (
                Apply,
                true,
                WriteOutcome::TargetChanged,
                (Pass::TargetChanged, false, true),
            ),
            (Check, false, Written(None), (Done(Applied), false, false)),
            (
                Check,
                true,
                Written(None),
                (Done(WouldChange), false, false),
            ),
            (
                Stdout { check: false },
                true,
                Written(None),
                (Done(Applied), true, false),
            ),
            (
                Stdout { check: true },
                false,
                Written(None),
                (Done(Applied), true, false),
            ),
            (
                Stdout { check: true },
                true,
                Written(None),
                (Done(WouldChange), true, false),
            ),
        ];
        for (disposition, changed, write, expected) in cases {
            assert_eq!(
                delivered(disposition, changed, write),
                expected,
                "{disposition:?} changed={changed}"
            );
        }
    }

    #[test]
    fn a_failed_print_or_write_ends_the_pass_in_its_error() {
        let refused = || std::io::Error::other("refused");
        let printed = deliver(
            Disposition::Stdout { check: false },
            true,
            || Err(Error::StdoutWrite(refused())),
            || unreachable!("--stdout never writes"),
        );
        assert!(matches!(printed, Err(Error::StdoutWrite(_))), "{printed:?}");
        let written = deliver(
            Disposition::Apply,
            true,
            || unreachable!("an apply never prints"),
            || Err(Error::write(Path::new("t"), refused())),
        );
        assert!(matches!(written, Err(Error::Write { .. })), "{written:?}");
    }
}
