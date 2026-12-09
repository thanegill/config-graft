//! The run sequence every backend shares: the retry loop that repeats a pass while
//! TARGET changes under it.

use std::path::Path;

use crate::backend::emit;
use crate::error::{Error, Outcome};
use crate::value::Leaf;
use crate::warning::{DiagnosticPath, Warning, WarningKind};

/// How many times a run reconciles before giving up on a TARGET that changes under
/// every write. One retry covers an app saving once in the window and a second a
/// save in two steps; a target still changing after that is being written
/// continuously, and racing it longer only widens the window.
const PASSES: usize = 3;

/// How one reconcile pass ended.
pub(crate) enum Pass {
    Done(Outcome),
    /// TARGET changed before the write could replace it; nothing was written.
    TargetChanged,
    /// TARGET was vacant after an earlier pass saw content, so the pass was not run.
    TargetEmptied,
}

/// Run each pass with `run_pass` over a fresh snapshot of `target` from
/// `take_snapshot`, until one ends the run.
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
pub(crate) fn run_passes<L: Leaf, S>(
    target: &Path,
    sep: &str,
    mut take_snapshot: impl FnMut() -> Result<S, Error>,
    is_vacant: impl Fn(&S) -> bool,
    mut run_pass: impl FnMut(S) -> Result<Pass, Error>,
) -> Result<Outcome, Error> {
    let mut seen_content = false;
    for pass in 1..=PASSES {
        let snapshot = take_snapshot()?;
        let vacant = is_vacant(&snapshot);
        let ended = if seen_content && vacant {
            Pass::TargetEmptied
        } else {
            run_pass(snapshot)?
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

    use super::run_passes;
    use crate::backend::{Backend, ByteBackend};
    use crate::error::{Error, Outcome};
    use crate::format::json::JsonLeaf;
    use crate::format::Json;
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

    /// How a raced run ended, and how many snapshots and passes it took.
    struct Race {
        outcome: Result<Outcome, Error>,
        snapshots: usize,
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
    /// at the start of each of the first `saves` passes, after its snapshot. A pass
    /// reads TARGET only through its snapshot, so for a pass that reaches its write
    /// the save meets the re-read before the rename exactly as one landing just
    /// before it would; a pass with nothing to change never notices it.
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

        let (mut snapshots, mut passes) = (0, 0);
        let outcome = run_passes::<JsonLeaf, _>(
            &args.target,
            JsonBackend::PATH_SEP,
            || {
                snapshots += 1;
                JsonBackend::snapshot(&args)
            },
            JsonBackend::is_vacant,
            |snapshot| {
                passes += 1;
                if passes <= saves {
                    save.to(&args.target, passes);
                }
                JsonBackend::pass(&args, snapshot)
            },
        );
        Race {
            outcome,
            snapshots,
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
        assert_eq!(race.snapshots, 3);
        assert_eq!(fs::read(&target).unwrap(), b"");
        assert_eq!(names(dir.path()), ["d.json", "t.json"]);
    }

    #[test]
    fn a_target_vacant_from_the_start_is_a_first_apply_in_one_pass() {
        for initial in [None, Some(""), Some("\n")] {
            let (_dir, target, race) = race_from(initial, 0, Save::NewValue);

            assert_eq!(race.outcome.unwrap(), Outcome::Applied, "{initial:?}");
            assert_eq!(race.snapshots, 1, "{initial:?}");
            assert_eq!(json_at(&target), json!({"managed": true}), "{initial:?}");
        }
    }
}
