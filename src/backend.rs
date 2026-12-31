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

use std::io::{BufWriter, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use crate::error::{Error, Outcome, Role};
use crate::format::directory::{self, Counterparts, FsLeaf};
use crate::format::{
    is_blank, parse_file, read_bytes, read_file, ComparedTarget, Format, InputPaths, Normalization,
};
use crate::hook::{self, EncodeMismatch, Hook, HookEnv, HookFailure};
use crate::reconcile::collapse::{self, NormalizedInput, Rewrites};
use crate::reconcile::{KeptKeys, MergeKeys, Options, Pairing};
use crate::run::{deliver, run_passes, Disposition, Pass};
use crate::value::{Leaf, Node};
use crate::warning::{drop_superseded, emit, DiagnosticPath, Warning, WarningKind};
use crate::write::WriteOutcome;
use crate::{symlink, ByteFlags, DirFlags, RunArgs};

/// Print `--diff`'s listing to stdout. A failed write is the run's error, as a
/// failed `--stdout` is: a caller reading the listing would otherwise take a
/// truncated one for the whole change.
fn print_diff(listing: impl std::fmt::Display) -> Result<(), Error> {
    let mut out = BufWriter::new(std::io::stdout().lock());
    write!(out, "{listing}")
        .and_then(|()| out.flush())
        .map_err(Error::StdoutWrite)
}

/// A reconciled result prepared for the output phase: the backend's
/// [`Backend::Output`], whether applying it would change on-disk state, and the
/// warnings preparing it raised. Produced by [`Backend::prepare`] in one step,
/// from the same [`Backend::TargetBytes`] the reconcile read.
pub(crate) struct Prepared<Output, L: Leaf> {
    output: Output,
    changed: bool,
    warnings: Vec<Warning<L>>,
}

/// The I/O boundary of a reconcile run. [`Backend::run`] owns the shared flow and
/// delegates the format-specific steps here.
pub(crate) trait Backend {
    type Leaf: Leaf;
    /// What a pass read of TARGET, once: for a byte format, its bytes (`None`: no
    /// file), the document `--decode` made of them, and the session the format
    /// settled from that document; nothing for a tree. Every step of the pass works
    /// from it, and for a byte format the write lands only while TARGET still holds
    /// those bytes.
    type TargetBytes;
    /// What [`Backend::prepare`] hands the write: the serialized bytes for a byte
    /// format, nothing for a tree, which is written from the result itself.
    type Output;
    /// The flags only this backend's subcommand has.
    type Flags;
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

    /// The parsed `--keep` paths, which only the byte formats take.
    fn kept_keys(_args: &RunArgs<Self::Flags>) -> KeptKeys {
        KeptKeys::default()
    }

    /// DESIRED, which must exist and be this backend's mapping: one absent (or, for
    /// a file, empty), unreadable or of another shape is refused in DESIRED's words.
    fn read_desired(args: &RunArgs<Self::Flags>) -> Result<Node<Self::Leaf>, Error>;

    /// BASE at `path`, or `None` when it is absent (or, for a file, empty). An
    /// error says what is wrong with a BASE that is there but unusable; the run
    /// reports it and goes on without it.
    fn read_base(
        args: &RunArgs<Self::Flags>,
        path: &Path,
    ) -> Result<Option<Node<Self::Leaf>>, Error>;

    /// Read this pass's [`Backend::TargetBytes`], before any input is parsed.
    fn read_target_bytes(args: &RunArgs<Self::Flags>) -> Result<Self::TargetBytes, Error>;

    /// Whether `target_bytes` shows TARGET with nothing in it -- absent, or only
    /// whitespace -- which a pass reconciles as a first apply. Default: never, as
    /// for a tree, which no pass retries.
    fn is_vacant(_target_bytes: &Self::TargetBytes) -> bool {
        false
    }

    /// TARGET as of `target_bytes`, or `None` when it is absent (or, for a file,
    /// empty), which is a first apply. One that is there but unreadable, or not this
    /// backend's mapping (a JSON array at the root, say), is refused: reconciling it
    /// as empty would write DESIRED over a file of keys the app owns. `desired` and
    /// `base` are the pass's other inputs, already read and normalized; a tree uses
    /// them to tell TARGET's managed entries from the app's own.
    fn read_target(
        args: &RunArgs<Self::Flags>,
        target_bytes: &Self::TargetBytes,
        desired: &Node<Self::Leaf>,
        base: Option<&Node<Self::Leaf>>,
    ) -> Result<Option<Node<Self::Leaf>>, Error>;

    /// Read what comparing `target` with `desired` and `base` takes reading. Default: the
    /// values are at hand.
    fn compare(
        _args: &RunArgs<Self::Flags>,
        target: Node<Self::Leaf>,
        _desired: &Node<Self::Leaf>,
        _base: Option<&Node<Self::Leaf>>,
    ) -> Result<ComparedTarget<Self::Leaf>, Error> {
        Ok(ComparedTarget {
            target,
            unusable_base: None,
        })
    }

    /// Reduce a freshly read input to the precision this run's output encoding can
    /// hold. [`read_inputs`] calls it on each of TARGET, DESIRED and BASE, so all
    /// three agree with what lands on disk -- prune compares TARGET against BASE, and
    /// normalizing only one of them strands a managed key that can then never be
    /// pruned. `--diff` and change detection compare the result with TARGET as read,
    /// so a value normalization rewrites is a change to the file. Refuses when the
    /// output encoding cannot carry a value at all, and reports what it rewrote so
    /// the collapse audit can judge what that costs. `target_bytes` holds what the
    /// format settled from TARGET, which decides the encoding. Default: nothing.
    fn normalize_for_run(
        _target_bytes: &Self::TargetBytes,
        _node: &Node<Self::Leaf>,
    ) -> Result<Option<Normalization<Self::Leaf>>, Error> {
        Ok(None)
    }

    /// Settle, across TARGET, DESIRED and BASE, a shape that one input alone leaves
    /// open, before anything compares them, and return what it has to warn about.
    /// Called once per pass, after [`Backend::normalize_for_run`]. Default: every
    /// input's shape is its own.
    fn unify(
        _args: &RunArgs<Self::Flags>,
        _target: &mut Node<Self::Leaf>,
        _desired: &mut Node<Self::Leaf>,
        _base: Option<&mut Node<Self::Leaf>>,
    ) -> Result<Vec<Warning<Self::Leaf>>, Error> {
        Ok(Vec::new())
    }

    /// Settle in the reconciled `result`, against `target` and `desired` as the
    /// reconcile saw them and paired their records, what only the writer can judge,
    /// before `--diff` and [`Backend::prepare`] compare them, with a warning for what
    /// that removed. Default: nothing.
    fn settle_result(
        _options: &Options,
        _target: &Node<Self::Leaf>,
        _desired: &Node<Self::Leaf>,
        _pairing: &Pairing,
        _result: &mut Node<Self::Leaf>,
    ) -> Vec<Warning<Self::Leaf>> {
        Vec::new()
    }

    /// Prepare the reconciled `result` for the output phase: its [`Backend::Output`],
    /// whether applying it would change on-disk state, and the warnings for what
    /// the write carries over, which the pass prints only once this succeeds.
    /// The first two come from
    /// `target_bytes`, the bytes `target` was parsed from: serializing from a later
    /// read could apply the comment-preserving edit to a template the reconcile
    /// never saw. `target` is as read, before [`Backend::normalize_for_run`] but in
    /// the shape [`Backend::unify`] settled, since what decides a change is the
    /// value a write would replace. `base` is the
    /// reconcile ancestor; the tree backend uses it here to refuse deleting app
    /// content before anything is written. Under [`Disposition::Check`], whatever
    /// `apply` would refuse before touching TARGET is refused here too, so a
    /// `--check` with a change pending predicts the apply.
    fn prepare(
        args: &RunArgs<Self::Flags>,
        target_bytes: &Self::TargetBytes,
        target: &Node<Self::Leaf>,
        result: &Node<Self::Leaf>,
        base: Option<&Node<Self::Leaf>>,
    ) -> Result<Prepared<Self::Output, Self::Leaf>, Error>;

    /// Apply the reconciled `result` to the target, or report that TARGET no longer
    /// holds `target_bytes` and write nothing.
    fn apply(
        args: &RunArgs<Self::Flags>,
        target_bytes: &Self::TargetBytes,
        target: &Node<Self::Leaf>,
        result: &Node<Self::Leaf>,
        output: &Self::Output,
    ) -> Result<WriteOutcome, Error>;

    /// Write `output` to stdout, for [`Disposition::Stdout`].
    fn print(output: &Self::Output) -> Result<(), Error>;

    /// The reconcile-run driver: [`Backend::pass`], repeated by [`run_passes`] while
    /// TARGET changes under it. Provided -- backends supply only the I/O ends above;
    /// every format shares this spine. Dispatched as `Backend::run`, e.g.
    /// `ByteBackend::<Json>::run(args)` / `Directory::run(args)`.
    fn run(args: &RunArgs<Self::Flags>) -> Result<Outcome, Error> {
        run_passes::<Self::Leaf, _>(
            &args.target,
            Self::PATH_SEP,
            || Self::read_target_bytes(args),
            Self::is_vacant,
            |target_bytes| Self::pass(args, target_bytes),
        )
    }

    /// One pass of [`Backend::run`], from `target_bytes`: read the three inputs,
    /// reconcile, then `--diff` / `--check` / `--stdout` / apply.
    fn pass(args: &RunArgs<Self::Flags>, target_bytes: Self::TargetBytes) -> Result<Pass, Error> {
        let Inputs {
            mut target,
            mut desired,
            mut base,
        } = read_inputs::<Self>(args, &target_bytes)?;

        let opts = Options {
            prune: !args.no_prune,
            kept_keys: Self::kept_keys(args),
            merge_keys: Self::merge_keys(args),
        };
        let mut warnings = Self::unify(args, &mut target.node, &mut desired.node, base.as_mut())?;
        // Diagnostics only: none of these change the exit code.
        let (mut result, reconciled, pairing) = collapse::reconcile_and_judge(
            target.for_audit(),
            desired.for_audit(),
            base.as_ref(),
            &opts,
        );
        let settled =
            Self::settle_result(&opts, &target.node, &desired.node, &pairing, &mut result);
        warnings.extend(reconciled);
        warnings.extend(settled);
        drop_superseded(&mut warnings);

        let before = target.as_read();
        // A warning says what the run does ("... is removed"), which a write
        // `prepare` refuses never does.
        let prepared = Self::prepare(args, &target_bytes, before, &result, base.as_ref()).map(
            |mut prepared| {
                warnings.append(&mut prepared.warnings);
                emit(&warnings, Self::PATH_SEP);
                prepared
            },
        );
        // Before `prepare`'s refusal: `--diff` is a preview, so it should still
        // show what the run would do to a target the writer then turns out to be
        // unable to represent.
        if args.diff {
            print_diff(before.diff(&result, Self::PATH_SEP))?;
        }
        let Prepared {
            output, changed, ..
        } = prepared?;

        deliver(
            args.disposition,
            changed,
            || Self::print(&output),
            || Self::apply(args, &target_bytes, &target.node, &result, &output),
        )
    }
}

/// One input as a pass read it: the node the reconcile works on and, when
/// normalization rewrote it, the node as read and what was rewritten in it.
struct ReadInput<L: Leaf> {
    node: Node<L>,
    original: Option<Node<L>>,
    rewritten: Rewrites,
}

impl<L: Leaf> ReadInput<L> {
    /// `node` as read, with what normalizing it produced, if anything.
    fn new(node: Node<L>, normalization: Option<Normalization<L>>) -> ReadInput<L> {
        match normalization {
            Some(normalized) => ReadInput {
                node: normalized.node,
                original: Some(node),
                rewritten: normalized.rewritten,
            },
            None => ReadInput {
                node,
                original: None,
                rewritten: Rewrites::new(),
            },
        }
    }

    /// The input as read, before any normalization but in the shape unify
    /// settled: what a write would replace, and what `--diff` and change
    /// detection compare the result against.
    fn as_read(&self) -> &Node<L> {
        self.original.as_ref().unwrap_or(&self.node)
    }

    /// This input as the collapse audit judges it.
    fn for_audit(&self) -> NormalizedInput<'_, L> {
        NormalizedInput {
            seen: &self.node,
            original: self.original.as_ref(),
            rewritten: &self.rewritten,
        }
    }
}

/// A pass's three inputs, read and normalized.
struct Inputs<L: Leaf> {
    target: ReadInput<L>,
    desired: ReadInput<L>,
    base: Option<Node<L>>,
}

/// Read and normalize a pass's inputs, TARGET from `target_bytes`: DESIRED, then
/// BASE, then TARGET, each normalized as it is read for the encoding the write
/// will use, which `target_bytes` settled before any of them was parsed.
///
/// An unusable DESIRED ends the pass before BASE is read, except for a file of a tree
/// that can't be read, which is found while comparing. An unusable BASE is reported at
/// once, ahead of a refusal of TARGET's contents and of the reconcile's warnings, and the
/// pass goes on without it, pruning nothing: a corrupt BASE must not look like a first
/// run, or a dropped key is silently never pruned. A TARGET that does not parse, or is not
/// this backend's mapping, then ends the pass. (A byte-format TARGET that cannot be opened
/// at all was refused before the pass began, when `target_bytes` was read.)
///
/// All three are normalized, so they stay comparable to each other and to what
/// lands on disk: prune compares TARGET against BASE, and normalizing only one
/// strands a managed key that can then never be pruned. BASE is never written, so
/// a BASE that cannot be normalized is kept as read rather than failing the run.
fn read_inputs<B: Backend + ?Sized>(
    args: &RunArgs<B::Flags>,
    target_bytes: &B::TargetBytes,
) -> Result<Inputs<B::Leaf>, Error> {
    let desired = B::read_desired(args)?;
    let normalization = B::normalize_for_run(target_bytes, &desired)?;
    let desired = ReadInput::new(desired, normalization);

    let report_unusable_base = |error: Error| {
        let reason = error.what_is_wrong();
        let warning = Warning::<B::Leaf> {
            path: DiagnosticPath::new(),
            kind: WarningKind::BaseUnusable { reason },
        };
        emit(&[warning], B::PATH_SEP);
    };
    let base = args.base.as_deref().and_then(|path| {
        B::read_base(args, path).unwrap_or_else(|error| {
            report_unusable_base(error);
            None
        })
    });
    let base = base.map(|base| match B::normalize_for_run(target_bytes, &base) {
        Ok(Some(normalized)) => normalized.node,
        _ => base,
    });

    let target = B::read_target(args, target_bytes, &desired.node, base.as_ref())?
        .unwrap_or_else(Node::empty_map);
    let ComparedTarget {
        target,
        unusable_base,
    } = B::compare(args, target, &desired.node, base.as_ref())?;
    let base = base.filter(|_| unusable_base.is_none());
    if let Some(error) = unusable_base {
        report_unusable_base(error);
    }
    let normalization = B::normalize_for_run(target_bytes, &target)?;
    let target = ReadInput::new(target, normalization);

    Ok(Inputs {
        target,
        desired,
        base,
    })
}

/// Byte-format backend over any [`Format`]. A newtype (rather than a blanket
/// `impl<F: Format> Backend for F`) keeps it disjoint from [`Directory`] for
/// coherence.
pub(crate) struct ByteBackend<F>(PhantomData<F>);

/// A byte format's [`Backend::TargetBytes`]: TARGET's bytes, the document
/// `--decode` made of them, and the session `F` settled from that document and the
/// flags.
pub(crate) struct TargetBytes<F: Format> {
    /// TARGET as read (`None`: no file): what vacancy is judged on, what `--encode`
    /// gets as the original, and what the write expects to find still there before
    /// it renames.
    raw: Option<Vec<u8>>,
    /// What `--decode` printed for `raw`; `None` when it did not run, which it does
    /// not for a vacant TARGET.
    decoded: Option<Vec<u8>>,
    session: F::Session,
}

impl<F: Format> TargetBytes<F> {
    /// The document the pass parses and serializes against: the decoded one, or
    /// TARGET's bytes when nothing decoded them.
    fn bytes(&self) -> Option<&[u8]> {
        self.decoded.as_deref().or(self.raw.as_deref())
    }
}

/// What `--decode` and `--encode` are told about a run whose pass read `original`
/// from TARGET, and run with `resolved`, the file the write lands on.
fn hook_env<'a, F: Format>(
    args: &'a RunArgs<ByteFlags<F>>,
    resolved: &'a Path,
    original: Option<&'a [u8]>,
) -> HookEnv<'a> {
    HookEnv {
        format: F::KIND.subcommand(),
        target: &args.target,
        target_resolved: resolved,
        original,
    }
}

/// The file the write lands on, for the hooks to be told: TARGET, unless
/// `--follow-symlinks` follows it through a link. A link the write would refuse is
/// TARGET too, since the refusal comes only when there is something to write.
fn hook_target<F: Format>(args: &RunArgs<ByteFlags<F>>) -> PathBuf {
    symlink::write_path(&args.target, args.flags.symlinks)
        .ok()
        .flatten()
        .unwrap_or_else(|| args.target.clone())
}

/// The refusal of `hook`'s `program` for TARGET at `target`.
fn hook_refusal<'a>(
    hook: Hook,
    program: &'a Path,
    target: &'a Path,
) -> impl FnOnce(HookFailure) -> Error + 'a {
    move |failure| Error::Hook {
        hook,
        program: program.to_path_buf(),
        target: target.to_path_buf(),
        failure,
    }
}

/// Whether `--decode`'s `program` turns `encoded`, what `--encode` printed, back into
/// `document`. Values are compared, as the format reads them from both, since an
/// encode may lay the document out its own way. The decode sees `encoded` as the next
/// run will, as the original, and so, like that run, is not asked about bytes that are
/// blank, which [`hook::encode`] accepts only for a blank document.
fn check_encoded<F: Format>(
    args: &RunArgs<ByteFlags<F>>,
    program: &Path,
    resolved: &Path,
    document: &[u8],
    encoded: &[u8],
) -> Result<(), EncodeMismatch> {
    if is_blank(encoded) {
        return Ok(());
    }
    let env = hook_env(args, resolved, Some(encoded));
    let decoded = hook::decode(program, &env).map_err(EncodeMismatch::Decode)?;
    let decoded = F::parse(&decoded).map_err(|failure| EncodeMismatch::Unreadable {
        kind: F::KIND,
        failure,
    })?;
    if F::parse(document).is_ok_and(|document| document == decoded) {
        Ok(())
    } else {
        Err(EncodeMismatch::OtherDocument)
    }
}

impl<F: Format> Backend for ByteBackend<F> {
    type Leaf = F::Leaf;
    type TargetBytes = TargetBytes<F>;
    type Output = Vec<u8>;
    type Flags = ByteFlags<F>;
    const PATH_SEP: &'static str = F::KIND.path_sep();

    fn merge_keys(args: &RunArgs<ByteFlags<F>>) -> MergeKeys {
        args.flags.merge_keys.clone()
    }

    fn kept_keys(args: &RunArgs<ByteFlags<F>>) -> KeptKeys {
        args.flags.kept_keys.clone()
    }

    fn unify(
        args: &RunArgs<ByteFlags<F>>,
        target: &mut Node<F::Leaf>,
        desired: &mut Node<F::Leaf>,
        base: Option<&mut Node<F::Leaf>>,
    ) -> Result<Vec<Warning<F::Leaf>>, Error> {
        let paths = InputPaths {
            target: &args.target,
            desired: &args.desired,
        };
        F::unify(
            &args.flags.merge_keys,
            &args.flags.format_flags,
            &paths,
            target,
            desired,
            base,
        )
    }

    fn settle_result(
        options: &Options,
        target: &Node<F::Leaf>,
        desired: &Node<F::Leaf>,
        pairing: &Pairing,
        result: &mut Node<F::Leaf>,
    ) -> Vec<Warning<F::Leaf>> {
        F::settle_result(options, target, desired, pairing, result)
    }

    /// Read through a symlinked TARGET, so under `--follow-symlinks` this is the
    /// file the write resolves to and re-reads before its rename. `--decode` runs
    /// here, once per pass, so a pass that finds TARGET changed under its write
    /// decodes the new bytes; it is not run on a vacant TARGET, which is a first
    /// apply, or an app's file caught empty mid-save, which `run_passes` refuses.
    fn read_target_bytes(args: &RunArgs<ByteFlags<F>>) -> Result<TargetBytes<F>, Error> {
        let raw = read_bytes(&args.target).map_err(|source| Error::read(&args.target, source))?;
        let decoded = match (&args.flags.hooks.decode, raw.as_deref()) {
            (Some(program), Some(raw)) if !is_blank(raw) => {
                let resolved = hook_target(args);
                let env = hook_env(args, &resolved, Some(raw));
                Some(hook::decode(program, &env).map_err(hook_refusal(
                    Hook::Decode,
                    program,
                    &args.target,
                ))?)
            }
            _ => None,
        };
        let document = decoded.as_deref().or(raw.as_deref());
        let session = F::session(document.unwrap_or_default(), &args.flags.format_flags);
        Ok(TargetBytes {
            raw,
            decoded,
            session,
        })
    }

    fn is_vacant(target_bytes: &TargetBytes<F>) -> bool {
        target_bytes.raw.as_deref().is_none_or(is_blank)
    }

    fn read_target(
        args: &RunArgs<ByteFlags<F>>,
        target_bytes: &TargetBytes<F>,
        _desired: &Node<F::Leaf>,
        _base: Option<&Node<F::Leaf>>,
    ) -> Result<Option<Node<F::Leaf>>, Error> {
        parse_file::<F>(Role::Target, &args.target, target_bytes.bytes())
    }

    fn read_desired(args: &RunArgs<ByteFlags<F>>) -> Result<Node<F::Leaf>, Error> {
        let desired = read_file::<F>(Role::Desired, &args.desired)?;
        desired.ok_or_else(|| Error::DesiredAbsent {
            path: args.desired.clone(),
            kind: F::KIND,
        })
    }

    fn read_base(
        _args: &RunArgs<ByteFlags<F>>,
        path: &Path,
    ) -> Result<Option<Node<F::Leaf>>, Error> {
        read_file::<F>(Role::Base, path)
    }

    fn normalize_for_run(
        target_bytes: &TargetBytes<F>,
        node: &Node<F::Leaf>,
    ) -> Result<Option<Normalization<F::Leaf>>, Error> {
        F::normalize_for_run(node, &target_bytes.session)
    }

    fn prepare(
        args: &RunArgs<ByteFlags<F>>,
        target_bytes: &TargetBytes<F>,
        target: &Node<F::Leaf>,
        result: &Node<F::Leaf>,
        _base: Option<&Node<F::Leaf>>,
    ) -> Result<Prepared<Vec<u8>, F::Leaf>, Error> {
        let current = target_bytes.bytes().unwrap_or_default();
        let session = &target_bytes.session;
        let vacant = Self::is_vacant(target_bytes);
        let value_changes = result != target || F::reencodes(session);
        let to_stdout = matches!(args.disposition, Disposition::Stdout { .. });
        let emits = to_stdout || vacant || value_changes;
        let warnings = F::refuse_on_write(result, target, session, emits)?;
        let output = F::serialize(result, target, current, session)?;
        // A file in another layout than this writer's (compact JSON, an Apple plist
        // that shares objects) is not a change while its value is the result's; a
        // first apply has no value to compare, so its bytes decide.
        let changed = if vacant {
            output != current
        } else {
            value_changes
        };
        // A symlinked TARGET without `--follow-symlinks` is refused here, before
        // the pass prints its warnings, for a `--check` that writes nothing as for
        // a write; `apply` looks again just before it writes.
        if changed && matches!(args.disposition, Disposition::Check | Disposition::Apply) {
            let resolved = symlink::write_path(&args.target, args.flags.symlinks)?;
            let written = resolved.as_deref().unwrap_or(&args.target);
            symlink::refuse_dangling(&crate::write::dest_dir(written))?;
        }
        let writes = changed && matches!(args.disposition, Disposition::Apply);
        let hooks = &args.flags.hooks;
        let output = match &hooks.encode {
            Some(encode) if to_stdout || writes => {
                let resolved = hook_target(args);
                let env = hook_env(args, &resolved, target_bytes.raw.as_deref());
                let encoded = hook::encode(encode, &output, &env).map_err(hook_refusal(
                    Hook::Encode,
                    encode,
                    &args.target,
                ))?;
                if let Some(decode) = hooks.decode.as_ref().filter(|_| hooks.check_encode) {
                    check_encoded::<F>(args, decode, &resolved, &output, &encoded).map_err(
                        |mismatch| Error::EncodeCheck {
                            encode: encode.clone(),
                            decode: decode.clone(),
                            target: args.target.clone(),
                            mismatch: Box::new(mismatch),
                        },
                    )?;
                }
                encoded
            }
            _ => output,
        };
        Ok(Prepared {
            changed,
            output,
            warnings,
        })
    }

    fn apply(
        args: &RunArgs<ByteFlags<F>>,
        target_bytes: &TargetBytes<F>,
        _target: &Node<F::Leaf>,
        _result: &Node<F::Leaf>,
        output: &Vec<u8>,
    ) -> Result<WriteOutcome, Error> {
        let resolved = symlink::write_path(&args.target, args.flags.symlinks)?;
        let written = resolved.as_deref().unwrap_or(&args.target);
        let expected = target_bytes.raw.as_deref();
        let outcome =
            crate::write::write_atomic(written, output, expected).map_err(
                |source| match &resolved {
                    Some(resolved) => Error::WriteThroughSymlink {
                        link: args.target.clone(),
                        resolved: resolved.clone(),
                        source,
                    },
                    None => Error::write(&args.target, source),
                },
            )?;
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
    fn print(output: &Vec<u8>) -> Result<(), Error> {
        // Flush too, so a deferred buffer error isn't lost.
        let mut out = std::io::stdout();
        out.write_all(output).map_err(Error::StdoutWrite)?;
        out.flush().map_err(Error::StdoutWrite)
    }
}

/// The `directory` (tree) backend.
pub(crate) struct Directory;

impl Directory {
    /// BASE where the run prunes. `--no-prune` removes nothing on BASE's word, a type
    /// change included, so what it holds then counts for nothing.
    fn base_to_prune_by<'a>(
        args: &RunArgs<DirFlags>,
        base: Option<&'a Node<FsLeaf>>,
    ) -> Option<&'a Node<FsLeaf>> {
        base.filter(|_| !args.no_prune)
    }
}

impl Backend for Directory {
    type Leaf = FsLeaf;
    // A tree is read entry by entry, so there are no bytes to check before the
    // write; that read/apply window is a SPEC section 10 trade-off.
    type TargetBytes = ();
    type Output = ();
    type Flags = DirFlags;
    const PATH_SEP: &'static str = "/";

    /// A tree's root is always a map, and `read_tree` refuses a non-directory, so
    /// the only shape left to refuse is an absent DESIRED.
    fn read_desired(args: &RunArgs<DirFlags>) -> Result<Node<FsLeaf>, Error> {
        let (manage_root, policy) = (args.flags.manage_root, args.flags.policy);
        directory::read_tree(&args.desired, manage_root, policy)?
            .ok_or_else(|| Error::MissingDesiredDirectory(args.desired.clone()))
    }

    fn read_base(args: &RunArgs<DirFlags>, path: &Path) -> Result<Option<Node<FsLeaf>>, Error> {
        let base = directory::read_tree(path, args.flags.manage_root, args.flags.policy)?;
        if let Some(base) = &base {
            directory::check_readable(base, None)?;
        }
        Ok(base)
    }

    fn read_target_bytes(_args: &RunArgs<DirFlags>) -> Result<(), Error> {
        Ok(())
    }

    fn read_target(
        args: &RunArgs<DirFlags>,
        _target_bytes: &(),
        desired: &Node<FsLeaf>,
        base: Option<&Node<FsLeaf>>,
    ) -> Result<Option<Node<FsLeaf>>, Error> {
        let mut managed = directory::entry_paths(desired)?;
        if let Some(base) = Self::base_to_prune_by(args, base) {
            managed.extend(directory::entry_paths(base)?);
        }
        let (manage_root, policy) = (args.flags.manage_root, args.flags.policy);
        directory::read_target_tree(&args.target, manage_root, policy, &managed)
    }

    fn compare(
        args: &RunArgs<DirFlags>,
        target: Node<FsLeaf>,
        desired: &Node<FsLeaf>,
        base: Option<&Node<FsLeaf>>,
    ) -> Result<ComparedTarget<FsLeaf>, Error> {
        let counterparts = Counterparts {
            desired: Some(desired),
            base: Self::base_to_prune_by(args, base),
        };
        let compared = directory::compare(target, counterparts, args.flags.policy)?;
        directory::check_readable(desired, Some(&compared.target))?;
        Ok(compared)
    }

    fn settle_result(
        _options: &Options,
        target: &Node<FsLeaf>,
        _desired: &Node<FsLeaf>,
        _pairing: &Pairing,
        result: &mut Node<FsLeaf>,
    ) -> Vec<Warning<FsLeaf>> {
        directory::keep_attrs_of_staying_dirs(target, result);
        Vec::new()
    }

    fn prepare(
        args: &RunArgs<DirFlags>,
        _target_bytes: &(),
        target: &Node<FsLeaf>,
        result: &Node<FsLeaf>,
        base: Option<&Node<FsLeaf>>,
    ) -> Result<Prepared<(), FsLeaf>, Error> {
        directory::refuse_aliased_names(&args.target, target, result)?;
        let base = Self::base_to_prune_by(args, base);
        directory::refuse_replacing_app_dirs(&args.target, target, result, base)?;
        // A tree has no byte form; change detection is a structural node compare.
        let changed = target != result;
        if changed {
            symlink::refuse_dangling(&args.target)?;
            let policy = args.flags.policy;
            directory::check_kept_xattrs_readable(&args.target, target, result, policy)?;
        }
        Ok(Prepared {
            output: (),
            changed,
            warnings: Vec::new(),
        })
    }

    fn apply(
        args: &RunArgs<DirFlags>,
        _target_bytes: &(),
        target: &Node<FsLeaf>,
        result: &Node<FsLeaf>,
        _output: &(),
    ) -> Result<WriteOutcome, Error> {
        directory::apply_tree(&args.target, Some(target), result, args.flags.policy)
            .map(|_| WriteOutcome::Written(None))
    }

    /// Never asked: the `directory` subcommand has no `--stdout`, so its runs never
    /// take [`Disposition::Stdout`], and a tree has no bytes to print.
    fn print(_output: &()) -> Result<(), Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Indent, Json};

    #[test]
    fn a_vacant_target_is_one_a_pass_would_reconcile_as_a_first_apply() {
        let vacant = |bytes: Option<&[u8]>| {
            ByteBackend::<Json>::is_vacant(&TargetBytes {
                raw: bytes.map(<[u8]>::to_vec),
                decoded: None,
                session: Indent::default(),
            })
        };

        assert!(vacant(None));
        assert!(vacant(Some(b"")));
        assert!(vacant(Some(b" \n\t")));
        assert!(!vacant(Some(b"{}")));
        assert!(!vacant(Some(b" {")));
    }
}
