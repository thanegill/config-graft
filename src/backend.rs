//! The reconcile-run driver, abstracted over the I/O boundary.
//!
//! The byte formats and the directory tree walk are the same spine with different
//! ends: read TARGET/DESIRED/BASE into `Node`s, reconcile, then
//! diff/check/stdout/apply. The [`Backend`] trait captures those ends so a single
//! [`Backend::run`] drives every format. Byte formats plug in via
//! [`ByteBackend<F>`] over any [`Format`]; [`Directory`] is the tree backend --
//! which deliberately does *not* implement the byte-oriented `Format` trait (a
//! tree has no single byte stream), so it lives here beside the formats rather
//! than among them.

use std::io::Write;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use crate::error::{Error, Outcome};
use crate::format::directory::{self, FsLeaf};
use crate::format::{
    is_blank, parse_file, read_bytes, read_file, Format, Normalization, WriteOpts,
};
use crate::reconcile::collapse::{self, NormalizedInput};
use crate::reconcile::{reconcile, MergeKeys, Options};
use crate::run::{run_passes, Pass};
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Warning, WarningKind};
use crate::write::WriteOutcome;
use crate::{symlink, ByteFlags, DirFlags, RunArgs};

/// Print run diagnostics to stderr. The one place a warning becomes text, so
/// every source of them looks the same to a reader.
///
/// Printed in one piece, since stderr is unbuffered, and before returning, so
/// each warning still reaches stderr before anything the run writes after it. A
/// stderr nobody reads (a closed pipe) loses the warnings, never the run.
pub(crate) fn emit<L: Leaf>(warnings: &[Warning<L>], sep: &str) {
    use std::fmt::Write as _;
    let mut text = String::new();
    for w in warnings {
        writeln!(text, "config-graft: warning: {}", w.render(sep)).expect("writing to a String");
    }
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// Print `--diff`'s listing to stdout. A failed write is the run's error, as a
/// failed `--stdout` is: a caller reading the listing would otherwise take a
/// truncated one for the whole change.
fn print_diff(listing: &str) -> Result<(), Error> {
    let mut out = std::io::stdout().lock();
    out.write_all(listing.as_bytes())
        .and_then(|()| out.flush())
        .map_err(Error::StdoutWrite)
}

/// A reconciled result prepared for the output phase: the backend's
/// [`Backend::Output`] and whether applying it would change on-disk state.
/// Produced by [`Backend::prepare`] in one step, from the same
/// [`Backend::Snapshot`] the reconcile read.
pub(crate) struct Prepared<Output> {
    output: Output,
    changed: bool,
}

/// The I/O boundary of a reconcile run. [`Backend::run`] owns the shared flow and
/// delegates the format-specific steps here.
pub(crate) trait Backend {
    type Leaf: Leaf;
    /// What TARGET held when a pass read it: its bytes (`None`: no file) for a byte
    /// format, nothing for a tree. Every step of the pass works from it, and for a
    /// byte format the write lands only while TARGET still holds it.
    type Snapshot;
    /// What [`Backend::prepare`] hands the write: the serialized bytes for a byte
    /// format, nothing for a tree, which is written from the result itself.
    type Output;
    /// The flags only this backend's subcommand has.
    type Flags;
    /// The output preferences a pass settles: [`WriteOpts`] for a byte format,
    /// nothing for a tree.
    type OutputOpts: Copy;
    /// Separator between key-path components in diagnostics (`--diff` lines and
    /// `merge` conflict warnings) and, for byte formats, in a `--merge-key` scope:
    /// the format's [`FormatKind::path_sep`](crate::format::FormatKind::path_sep)
    /// for byte formats, `/` for a directory tree.
    const PATH_SEP: &'static str;

    /// The parsed `--merge-key` specs, which byte formats parse against their own
    /// key-path separator. A tree has no arrays, so it has none.
    fn merge_keys(_args: &RunArgs<Self::Flags>) -> MergeKeys {
        MergeKeys::default()
    }
    /// Error for a DESIRED that is absent or empty, as opposed to unparseable.
    fn error_desired_absent(path: PathBuf) -> Error;
    /// Error for a DESIRED whose root is not this backend's mapping shape.
    fn error_desired_not_mapping(path: PathBuf) -> Error;
    /// Error for a TARGET that parsed but whose root is not this backend's mapping
    /// shape -- a JSON array at the root, say. Distinct from an absent TARGET,
    /// which is legitimately empty.
    fn error_target_not_mapping(path: PathBuf) -> Error;

    /// Read a path into a `Node`. `Ok(None)` means absent/coercible-to-empty; an
    /// `Err` is a hard failure (e.g. a non-directory target for the tree backend).
    fn read(args: &RunArgs<Self::Flags>, path: &Path) -> Result<Option<Node<Self::Leaf>>, Error>;

    /// Take this pass's [`Backend::Snapshot`] of TARGET.
    fn snapshot(args: &RunArgs<Self::Flags>) -> Result<Self::Snapshot, Error>;

    /// Whether `snapshot` shows TARGET with nothing in it -- absent, or only
    /// whitespace -- which a pass reconciles as a first apply. Default: never, as
    /// for a tree, which no pass retries.
    fn is_vacant(_snapshot: &Self::Snapshot) -> bool {
        false
    }

    /// TARGET as of `snapshot`, with [`Backend::read`]'s meaning of `Ok(None)`.
    fn read_target(
        args: &RunArgs<Self::Flags>,
        snapshot: &Self::Snapshot,
    ) -> Result<Option<Node<Self::Leaf>>, Error>;

    /// This pass's settled output preferences. [`Backend::pass`] takes them once, up
    /// front, and hands the same value to every step: plist's `--plist-format follow`
    /// reads them off the snapshot, and the date floor that
    /// [`Backend::normalize_for_run`] applies to all three inputs depends on them.
    fn write_opts(args: &RunArgs<Self::Flags>, snapshot: &Self::Snapshot) -> Self::OutputOpts;

    /// Reduce a freshly read input to the precision this run's output encoding can
    /// hold. [`Backend::pass`] calls it on each of TARGET, DESIRED and BASE, so all
    /// three agree with what lands on disk -- prune compares TARGET against BASE, and
    /// normalizing only one of them strands a managed key that can then never be
    /// pruned. `--diff` and change detection compare the result with TARGET as read,
    /// so a value normalization rewrites is a change to the file. Refuses when the
    /// output encoding cannot carry a value at all, and reports any array whose
    /// elements it made equal so [`Backend::pass`] can decide whether that actually
    /// costs anything. Default: nothing to adjust.
    fn normalize_for_run(
        _opts: Self::OutputOpts,
        _node: &Node<Self::Leaf>,
    ) -> Result<Option<Normalization<Self::Leaf>>, Error> {
        Ok(None)
    }

    /// Prepare the reconciled `result` for the output phase: its [`Backend::Output`]
    /// and whether applying it would change on-disk state. Both come from `snapshot`,
    /// the bytes `target` was parsed from: serializing from a later read could apply
    /// the comment-preserving edit to a template the reconcile never saw. `target` is
    /// as read, before [`Backend::normalize_for_run`], since what decides a change is
    /// the value a write would replace. `base` is the reconcile ancestor; the tree
    /// backend uses it here to refuse deleting app content before anything is
    /// written. Refusals that depend on the trees live here because
    /// [`Backend::preflight_write`] sees only `args`.
    fn prepare(
        args: &RunArgs<Self::Flags>,
        opts: Self::OutputOpts,
        snapshot: &Self::Snapshot,
        target: &Node<Self::Leaf>,
        result: &Node<Self::Leaf>,
        base: Option<&Node<Self::Leaf>>,
    ) -> Result<Prepared<Self::Output>, Error>;

    /// Apply the reconciled `result` to the target, or report that TARGET no longer
    /// matches `snapshot` and write nothing.
    fn apply(
        args: &RunArgs<Self::Flags>,
        snapshot: &Self::Snapshot,
        target: &Node<Self::Leaf>,
        result: &Node<Self::Leaf>,
        output: &Self::Output,
    ) -> Result<WriteOutcome, Error>;

    /// Under `--stdout`, write `output` to stdout and return `true`: the run then
    /// writes nothing else. Default: `false`, for a backend with no `--stdout`.
    fn write_stdout(_args: &RunArgs<Self::Flags>, _output: &Self::Output) -> Result<bool, Error> {
        Ok(false)
    }

    /// Refuse now what [`Backend::apply`] would refuse before writing anything, so a
    /// `--check` with a change pending predicts the apply. Default: nothing to refuse.
    fn preflight_write(_args: &RunArgs<Self::Flags>) -> Result<(), Error> {
        Ok(())
    }

    /// The reconcile-run driver: [`Backend::pass`], repeated by [`run_passes`] while
    /// TARGET changes under it. Provided -- backends supply only the I/O ends above;
    /// every format shares this spine. Dispatched as `Backend::run`, e.g.
    /// `ByteBackend::<Json>::run(args)` / `Directory::run(args)`.
    fn run(args: &RunArgs<Self::Flags>) -> Result<Outcome, Error> {
        run_passes::<Self::Leaf, _>(
            &args.target,
            Self::PATH_SEP,
            || Self::snapshot(args),
            Self::is_vacant,
            |snapshot| Self::pass(args, snapshot),
        )
    }

    /// One pass of [`Backend::run`], from `snapshot`: read the three inputs,
    /// reconcile, then `--diff` / `--check` / `--stdout` / apply.
    fn pass(args: &RunArgs<Self::Flags>, snapshot: Self::Snapshot) -> Result<Pass, Error> {
        // Settled before any input is parsed: every input is normalized for the
        // encoding the write will use, so all three stay comparable to each other
        // and to what lands on disk.
        let write_opts = Self::write_opts(args, &snapshot);

        // The unreadable-TARGET wording is about not mistaking it for empty, which
        // says nothing about DESIRED.
        let mut desired = Self::read(args, &args.desired)
            .map_err(|e| match e {
                Error::Unreadable {
                    path,
                    kind,
                    failure,
                } => Error::UnreadableDesired {
                    path,
                    kind,
                    failure,
                },
                other => other,
            })?
            .ok_or_else(|| Self::error_desired_absent(args.desired.clone()))?;
        if !desired.is_map() {
            return Err(Self::error_desired_not_mapping(args.desired.clone()));
        }
        // Kept as read: what an array lost to normalization is only visible against
        // what its elements held before.
        let mut desired_as_read = None;
        let desired_risks = match Self::normalize_for_run(write_opts, &desired)? {
            Some(normalized) => {
                desired_as_read = Some(std::mem::replace(&mut desired, normalized.node));
                normalized.rewritten
            }
            None => Vec::new(),
        };

        // Only an *absent* TARGET is empty. Treating an unreadable or non-mapping
        // one as empty would write DESIRED over a file of keys the app owns.
        let mut target = match Self::read_target(args, &snapshot)? {
            Some(node) if node.is_map() => node,
            Some(_) => return Err(Self::error_target_not_mapping(args.target.clone())),
            None => Node::empty_map(),
        };
        // Kept as read, as DESIRED is, and for `--diff`, which against the
        // normalized node would show nothing and disagree with the `--check` that
        // compares against the bytes on disk.
        let mut target_as_read = None;
        let target_risks = match Self::normalize_for_run(write_opts, &target)? {
            Some(normalized) => {
                target_as_read = Some(std::mem::replace(&mut target, normalized.node));
                normalized.rewritten
            }
            None => Vec::new(),
        };

        // A missing or empty BASE is a first run. One that is there but unusable
        // disables pruning too, but says so: otherwise a corrupt snapshot looks
        // exactly like a first run, and a dropped key is silently never pruned.
        let mut base = None;
        if let Some(path) = args.base.as_deref() {
            let unusable = match Self::read(args, path) {
                Ok(None) => None,
                Ok(Some(node)) if node.is_map() => {
                    base = Some(node);
                    None
                }
                Ok(Some(_)) => Some(Self::error_target_not_mapping(path.to_path_buf())),
                Err(error) => Some(error),
            };
            if let Some(error) = unusable {
                emit::<Self::Leaf>(
                    &[Warning {
                        path: DiagnosticPath::new(),
                        kind: WarningKind::BaseUnusable {
                            reason: error.what_is_wrong(),
                        },
                    }],
                    Self::PATH_SEP,
                );
            }
        }
        // BASE must be normalized too, or a floored TARGET never equals it and a
        // managed key can never be pruned. BASE is never written, so a failure here
        // leaves it as read rather than failing the run.
        if let Some(base) = base.as_mut() {
            if let Ok(Some(normalized)) = Self::normalize_for_run(write_opts, base) {
                *base = normalized.node;
            }
        }

        let opts = Options {
            prune: !args.no_prune,
            merge_keys: Self::merge_keys(args),
        };
        let (result, mut warnings) = reconcile(&target, &desired, base.as_ref(), &opts);
        let inputs = [Some(&target), Some(&desired), base.as_ref()];
        warnings.splice(
            0..0,
            opts.merge_keys.unused_scopes(inputs.into_iter().flatten()),
        );
        // Diagnostics only: none of these change the exit code.
        collapse::judge(
            NormalizedInput {
                seen: &target,
                original: target_as_read.as_ref(),
                rewritten: &target_risks,
            },
            NormalizedInput {
                seen: &desired,
                original: desired_as_read.as_ref(),
                rewritten: &desired_risks,
            },
            &result,
            &opts,
            &mut warnings,
        );
        emit(&warnings, Self::PATH_SEP);

        let before = target_as_read.as_ref().unwrap_or(&target);
        // Before `prepare`, which serializes and can refuse: `--diff` is a preview,
        // so it should still show what the run would do to a target the writer then
        // turns out to be unable to represent.
        if args.diff {
            print_diff(&before.diff(&result, Self::PATH_SEP))?;
        }

        let Prepared { output, changed } =
            Self::prepare(args, write_opts, &snapshot, before, &result, base.as_ref())?;

        // `--stdout` writes nothing to TARGET, so a refusal of that write has
        // nothing to predict; under `--check` it still prints the result.
        let pending = if args.check && changed {
            Outcome::WouldChange
        } else {
            Outcome::Applied
        };
        if Self::write_stdout(args, &output)? {
            return Ok(Pass::Done(pending));
        }
        if args.check {
            if changed {
                Self::preflight_write(args)?;
            }
            return Ok(Pass::Done(pending));
        }
        if changed {
            let written = Self::apply(args, &snapshot, &target, &result, &output)?;
            if written == WriteOutcome::TargetChanged {
                return Ok(Pass::TargetChanged);
            }
        }
        Ok(Pass::Done(Outcome::Applied))
    }
}

/// Byte-format backend over any [`Format`]. A newtype (rather than a blanket
/// `impl<F: Format> Backend for F`) keeps it disjoint from [`Directory`] for
/// coherence.
pub(crate) struct ByteBackend<F>(PhantomData<F>);

impl<F: Format> Backend for ByteBackend<F> {
    type Leaf = F::Leaf;
    type Snapshot = Option<Vec<u8>>;
    type Output = Vec<u8>;
    type Flags = ByteFlags;
    type OutputOpts = WriteOpts;
    const PATH_SEP: &'static str = F::KIND.path_sep();

    fn merge_keys(args: &RunArgs<ByteFlags>) -> MergeKeys {
        args.flags.merge_keys.clone()
    }

    /// Read through a symlinked TARGET, so under `--follow-symlinks` this is the
    /// file the write resolves to and re-reads before its rename.
    fn snapshot(args: &RunArgs<ByteFlags>) -> Result<Option<Vec<u8>>, Error> {
        read_bytes(&args.target).map_err(|source| Error::read(&args.target, source))
    }

    fn is_vacant(snapshot: &Option<Vec<u8>>) -> bool {
        snapshot.as_deref().is_none_or(is_blank)
    }

    fn read_target(
        args: &RunArgs<ByteFlags>,
        snapshot: &Option<Vec<u8>>,
    ) -> Result<Option<Node<F::Leaf>>, Error> {
        parse_file::<F>(&args.target, snapshot.as_deref())
    }

    fn write_opts(args: &RunArgs<ByteFlags>, snapshot: &Option<Vec<u8>>) -> WriteOpts {
        F::resolve_write_opts(
            snapshot.as_deref().unwrap_or_default(),
            args.flags.write_opts,
        )
    }

    fn normalize_for_run(
        opts: WriteOpts,
        node: &Node<F::Leaf>,
    ) -> Result<Option<Normalization<F::Leaf>>, Error> {
        F::normalize_for_run(node, opts)
    }

    fn error_desired_absent(path: PathBuf) -> Error {
        Error::DesiredAbsent {
            path,
            kind: F::KIND,
        }
    }

    fn error_desired_not_mapping(path: PathBuf) -> Error {
        Error::DesiredNotMapping {
            path,
            kind: F::KIND,
        }
    }

    fn error_target_not_mapping(path: PathBuf) -> Error {
        Error::TargetNotMapping {
            path,
            kind: F::KIND,
        }
    }

    fn read(_args: &RunArgs<ByteFlags>, path: &Path) -> Result<Option<Node<F::Leaf>>, Error> {
        read_file::<F>(path)
    }

    fn prepare(
        args: &RunArgs<ByteFlags>,
        opts: WriteOpts,
        snapshot: &Option<Vec<u8>>,
        target: &Node<F::Leaf>,
        result: &Node<F::Leaf>,
        _base: Option<&Node<F::Leaf>>,
    ) -> Result<Prepared<Vec<u8>>, Error> {
        let current = snapshot.as_deref().unwrap_or_default();
        let vacant = Self::is_vacant(snapshot);
        let value_changes = result != target || F::changes_encoding(current, opts);
        let emits = args.flags.stdout || vacant || value_changes;
        emit(
            &F::refuse_on_write(result, target, current, opts, emits)?,
            Self::PATH_SEP,
        );
        let output = F::serialize(result, current, opts)?;
        // A file in another layout than this writer's (compact JSON, an Apple plist
        // that shares objects) is not a change while its value is the result's; a
        // first apply has no value to compare, so its bytes decide.
        let changed = if vacant {
            output != current
        } else {
            value_changes
        };
        Ok(Prepared { changed, output })
    }

    fn apply(
        args: &RunArgs<ByteFlags>,
        snapshot: &Option<Vec<u8>>,
        _target: &Node<F::Leaf>,
        _result: &Node<F::Leaf>,
        output: &Vec<u8>,
    ) -> Result<WriteOutcome, Error> {
        let resolved = symlink::write_path(&args.target, args.flags.symlinks)?;
        let written = resolved.as_deref().unwrap_or(&args.target);
        let outcome =
            crate::write::write_atomic(written, output, snapshot.as_deref()).map_err(|source| {
                match &resolved {
                    Some(resolved) => Error::WriteThroughSymlink {
                        link: args.target.clone(),
                        resolved: resolved.clone(),
                        source,
                    },
                    None => Error::write(&args.target, source),
                }
            })?;
        if let WriteOutcome::Written(Some(change)) = outcome {
            emit::<F::Leaf>(
                &[Warning {
                    path: DiagnosticPath::new(),
                    kind: WarningKind::SpecialModeBitsCleared {
                        file: written.to_path_buf(),
                        change,
                    },
                }],
                Self::PATH_SEP,
            );
        }
        Ok(outcome)
    }

    /// Surfaces write failures (ENOSPC/EIO/BrokenPipe/...): a discarded error means
    /// `config-graft ... --stdout > file` could truncate the file yet still exit 0.
    fn write_stdout(args: &RunArgs<ByteFlags>, output: &Vec<u8>) -> Result<bool, Error> {
        if !args.flags.stdout {
            return Ok(false);
        }
        // Flush too, so a deferred buffer error isn't lost.
        let mut out = std::io::stdout();
        out.write_all(output).map_err(Error::StdoutWrite)?;
        out.flush().map_err(Error::StdoutWrite)?;
        Ok(true)
    }

    fn preflight_write(args: &RunArgs<ByteFlags>) -> Result<(), Error> {
        symlink::write_path(&args.target, args.flags.symlinks).map(|_| ())
    }
}

/// The `directory` (tree) backend.
pub(crate) struct Directory;

impl Backend for Directory {
    type Leaf = FsLeaf;
    // A tree is read entry by entry, so there is no single snapshot to check before
    // the write; that read/apply window is a SPEC section 10 trade-off.
    type Snapshot = ();
    type Output = ();
    type Flags = DirFlags;
    type OutputOpts = ();
    const PATH_SEP: &'static str = "/";

    fn error_desired_absent(path: PathBuf) -> Error {
        Error::MissingDesiredDirectory(path)
    }

    // `read_tree` refuses a non-directory DESIRED, so this is unreachable.
    fn error_desired_not_mapping(path: PathBuf) -> Error {
        Error::NotDirectory(path)
    }

    // A tree's root is always a map and `read_tree` already refuses a non-directory,
    // so this is unreachable; it exists to keep the trait total.
    fn error_target_not_mapping(path: PathBuf) -> Error {
        Error::NotDirectory(path)
    }

    fn read(args: &RunArgs<DirFlags>, path: &Path) -> Result<Option<Node<FsLeaf>>, Error> {
        // A tree is walked, not parsed, so nothing can be rewritten on the way in.
        directory::read_tree(path, args.flags.manage_root, args.flags.policy)
    }

    fn snapshot(_args: &RunArgs<DirFlags>) -> Result<(), Error> {
        Ok(())
    }

    fn read_target(
        args: &RunArgs<DirFlags>,
        _snapshot: &(),
    ) -> Result<Option<Node<FsLeaf>>, Error> {
        let mut managed = directory::entry_paths(&args.desired);
        // BASE's contents decide only what is pruned.
        if let Some(base) = args.base.as_ref().filter(|_| !args.no_prune) {
            managed.extend(directory::entry_paths(base));
        }
        let (manage_root, policy) = (args.flags.manage_root, args.flags.policy);
        directory::read_target_tree(&args.target, manage_root, policy, &managed)
    }

    fn write_opts(_args: &RunArgs<DirFlags>, _snapshot: &()) {}

    fn prepare(
        args: &RunArgs<DirFlags>,
        _opts: (),
        _snapshot: &(),
        target: &Node<FsLeaf>,
        result: &Node<FsLeaf>,
        base: Option<&Node<FsLeaf>>,
    ) -> Result<Prepared<()>, Error> {
        directory::refuse_aliased_names(&args.target, target, result)?;
        // `--no-prune` removes nothing on BASE's word, a type change included.
        let base = base.filter(|_| !args.no_prune);
        directory::refuse_replacing_app_dirs(&args.target, target, result, base)?;
        // A tree has no byte form; change detection is a structural node compare.
        Ok(Prepared {
            output: (),
            changed: target != result,
        })
    }

    fn apply(
        args: &RunArgs<DirFlags>,
        _snapshot: &(),
        target: &Node<FsLeaf>,
        result: &Node<FsLeaf>,
        _output: &(),
    ) -> Result<WriteOutcome, Error> {
        directory::apply_tree(&args.target, Some(target), result, args.flags.policy)
            .map(|_| WriteOutcome::Written(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Json;

    #[test]
    fn a_vacant_target_is_one_a_pass_would_reconcile_as_a_first_apply() {
        let vacant =
            |bytes: Option<&[u8]>| ByteBackend::<Json>::is_vacant(&bytes.map(<[u8]>::to_vec));

        assert!(vacant(None));
        assert!(vacant(Some(b"")));
        assert!(vacant(Some(b" \n\t")));
        assert!(!vacant(Some(b"{}")));
        assert!(!vacant(Some(b" {")));
    }
}
