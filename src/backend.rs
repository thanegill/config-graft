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

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use crate::error::{Error, Outcome};
use crate::format::directory::{self, FsLeaf};
use crate::format::{
    is_blank, parse_file, read_bytes, read_file, Format, Normalization, Normalized, WriteOpts,
};
use crate::reconcile::{key_of, merge_key_fields, reconcile, ManagedPath, MergeKeys, Options};
use crate::render::render_selector;
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Source, Step, Warning, WarningKind};
use crate::write::WriteOutcome;
use crate::{symlink, ByteFlags, DirFlags, RunArgs};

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

/// What the engine matched an array element by: `(None, element)` for its whole
/// value, or `(Some(field), value)` for the merge-key field it carries.
type Identity<'a, L> = (Option<&'a str>, &'a Node<L>);

/// One input as the reconcile saw it, beside the same input as it was read and why
/// normalization rewrote anything in it ([`RewriteReasons`]). Normalization rewrites
/// values in place, so `seen` and `read` share a shape and pair off by position.
struct Input<'a, L: Leaf> {
    seen: &'a Node<L>,
    read: &'a Node<L>,
    rewritten_under: &'a RewriteReasons<'a>,
}

impl<L: Leaf> Clone for Input<'_, L> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<L: Leaf> Copy for Input<'_, L> {}

impl<'a, L: Leaf> Input<'a, L> {
    /// The same input one map key down, if it holds that key.
    fn child(self, key: &str) -> Option<Input<'a, L>> {
        Some(Input {
            seen: self.seen.as_map()?.get(key)?,
            read: self.read.as_map()?.get(key)?,
            rewritten_under: self.rewritten_under,
        })
    }

    /// The same input at the element `index` of its array.
    fn element(self, index: usize) -> Option<Input<'a, L>> {
        match (self.seen, self.read) {
            (Node::Array(seen), Node::Array(read)) => Some(Input {
                seen: seen.get(index)?,
                read: read.get(index)?,
                rewritten_under: self.rewritten_under,
            }),
            _ => None,
        }
    }
}

/// Why normalization rewrote something under each array: for an array's path, the
/// reason the first record whose path passes through it gives, `None` when none
/// does. A trie over the records' paths, which one pass builds and a lookup walks.
///
/// A lookup only ever names an array, and a record names a rewritten leaf, so a
/// record under an array steps into it by an index. The trie therefore keeps each
/// path only down to the array its last index steps into, skips a path with no
/// index, and skips a path identical to the last one it stored: a value deep in
/// nested maps, or one of many under the same deep array, then costs one scan of
/// its path rather than a hashed trie step per level.
struct RewriteReasons<'a> {
    children: HashMap<(usize, &'a Step), usize>,
    /// The reason at each node; node 0 is the root, present once a path is stored.
    reasons: Vec<&'static str>,
}

impl<'a> RewriteReasons<'a> {
    fn new<L: Leaf>(rewritten: &'a [Normalized<L>]) -> RewriteReasons<'a> {
        let mut trie = RewriteReasons {
            children: HashMap::new(),
            reasons: Vec::new(),
        };
        let mut stored: &[Step] = &[];
        for record in rewritten {
            let Some(deepest_array) = record
                .path
                .iter()
                .rposition(|step| matches!(step, Step::Index(_)))
                .map(|position| &record.path[..position])
            else {
                continue;
            };
            if trie.reasons.is_empty() {
                trie.reasons.push(record.because);
            } else if deepest_array == stored {
                continue;
            }
            stored = deepest_array;
            let mut node = 0;
            for step in deepest_array {
                let next = trie.reasons.len();
                node = *trie.children.entry((node, step)).or_insert_with(|| {
                    trie.reasons.push(record.because);
                    next
                });
            }
        }
        trie
    }

    /// Why normalization rewrote anything in the array at this path; records are
    /// stored only down to their deepest array, so a map has no meaningful answer.
    fn under(&self, array: &[Step]) -> Option<&'static str> {
        let mut node = 0;
        for step in array {
            node = *self.children.get(&(node, step))?;
        }
        self.reasons.get(node).copied()
    }
}

/// An array the reconcile combined out of TARGET's and DESIRED's, where membership
/// is a set and so an element can be lost to another. Per input, each element's
/// identity as the engine matched it, beside what that identity was as read: the
/// whole element, or its merge-key field's value.
struct CombinedArray<'a, L: Leaf> {
    path: DiagnosticPath,
    target: Vec<(Identity<'a, L>, &'a Node<L>)>,
    desired: Vec<(Identity<'a, L>, &'a Node<L>)>,
    /// The identity of each element of the result.
    survivors: Vec<Identity<'a, L>>,
    /// Why normalization rewrote anything in this array; `None` when it rewrote
    /// nothing, and so cannot have made two of its elements one.
    because: Option<&'static str>,
}

impl<'a, L: Leaf> CombinedArray<'a, L> {
    fn origins(&self, source: Source) -> &[(Identity<'a, L>, &'a Node<L>)] {
        match source {
            Source::Target => &self.target,
            Source::Desired => &self.desired,
        }
    }
}

/// Every array the reconcile combined out of TARGET's and DESIRED's, found by
/// walking both inputs and the result in step the way the engine walked them:
/// through the map keys both inputs hold and, under `--merge-key`, into each record
/// the two inputs share, which the engine merges field by field. Nothing else
/// descends into an element: the engine takes one whole, so an array inside it is
/// never combined with anything, and its position in the result says nothing about
/// which input element it came from.
fn combined_arrays<'a, L: Leaf>(
    target: Input<'a, L>,
    desired: Input<'a, L>,
    result: &'a Node<L>,
    opts: &Options,
) -> Vec<CombinedArray<'a, L>> {
    let mut found = Vec::new();
    collect_combined(
        [target, desired],
        result,
        opts,
        &mut ManagedPath::new(),
        &mut DiagnosticPath::new(),
        &mut [DiagnosticPath::new(), DiagnosticPath::new()],
        &mut found,
    );
    found
}

/// [`combined_arrays`]' walk. `scope` is the path merge-key candidates are looked
/// up by, which restarts inside a keyed record as the engine's does; `path` is
/// where a warning about this level points; `positions` is where each input holds
/// it, which is how normalization records name what they rewrote.
fn collect_combined<'a, L: Leaf>(
    [target, desired]: [Input<'a, L>; 2],
    result: &'a Node<L>,
    opts: &Options,
    scope: &mut ManagedPath,
    path: &mut DiagnosticPath,
    positions: &mut [DiagnosticPath; 2],
    found: &mut Vec<CombinedArray<'a, L>>,
) {
    match (target.seen, desired.seen, result) {
        (Node::Map(_), Node::Map(desired_map), Node::Map(result_map)) => {
            for key in desired_map.keys() {
                let (Some(target), Some(desired), Some(result)) =
                    (target.child(key), desired.child(key), result_map.get(key))
                else {
                    continue;
                };
                scope.push(key.clone());
                path.push(Step::Key(key.clone()));
                for position in positions.iter_mut() {
                    position.push(Step::Key(key.clone()));
                }
                collect_combined(
                    [target, desired],
                    result,
                    opts,
                    scope,
                    path,
                    positions,
                    found,
                );
                scope.pop();
                path.pop();
                for position in positions.iter_mut() {
                    position.pop();
                }
            }
        }
        (Node::Array(target_seen), Node::Array(desired_seen), Node::Array(result_seen)) => {
            let keys = merge_key_fields(target_seen, desired_seen, opts, scope);
            let identify = |element: &'a Node<L>| match keys {
                None => Some((None, element)),
                Some(keys) => key_of(element, keys).map(|(field, value)| (Some(field), value)),
            };
            let origins = |input: Input<'a, L>| -> Vec<(Identity<'a, L>, &'a Node<L>)> {
                let (Node::Array(seen), Node::Array(read)) = (input.seen, input.read) else {
                    return Vec::new();
                };
                seen.iter()
                    .zip(read)
                    .filter_map(|(seen, read)| {
                        let identity = identify(seen)?;
                        let original = match identity.0 {
                            None => read,
                            Some(field) => read.as_map()?.get(field)?,
                        };
                        Some((identity, original))
                    })
                    .collect()
            };
            let because = [target, desired]
                .iter()
                .zip(positions.iter())
                .find_map(|(input, position)| input.rewritten_under.under(position));
            found.push(CombinedArray {
                path: path.clone(),
                target: origins(target),
                desired: origins(desired),
                survivors: result_seen.iter().filter_map(identify).collect(),
                because,
            });

            let Some(keys) = keys else { return };
            let first_index_by_key = |seen: &'a [Node<L>]| {
                let mut first: HashMap<(&'a str, &'a Node<L>), usize> = HashMap::new();
                for (index, element) in seen.iter().enumerate() {
                    if let Some(identity) = key_of(element, keys) {
                        first.entry(identity).or_insert(index);
                    }
                }
                first
            };
            let (target_first, desired_first) = (
                first_index_by_key(target_seen),
                first_index_by_key(desired_seen),
            );
            for survivor in result_seen {
                let Some(identity) = key_of(survivor, keys) else {
                    continue;
                };
                let (Some(&target_index), Some(&desired_index)) =
                    (target_first.get(&identity), desired_first.get(&identity))
                else {
                    continue;
                };
                let (Some(target), Some(desired)) =
                    (target.element(target_index), desired.element(desired_index))
                else {
                    continue;
                };
                let (field, value) = identity;
                path.push(Step::Selector {
                    field: field.to_string(),
                    value: value.to_string(),
                });
                positions[0].push(Step::Index(target_index));
                positions[1].push(Step::Index(desired_index));
                collect_combined(
                    [target, desired],
                    survivor,
                    opts,
                    &mut ManagedPath::new(),
                    path,
                    positions,
                    found,
                );
                path.pop();
                for position in positions.iter_mut() {
                    position.pop();
                }
            }
        }
        _ => {}
    }
}

/// Report arrays where normalization conflated values an input distinguished and
/// the reconcile then kept fewer of them than there were distinct originals.
///
/// Normalizing can make two array elements equal (an XML plist run floors dates, so
/// two instants under a second apart become one value), and array membership is a
/// set, so only one survives. This is diagnostic, not fatal: the run reports what it
/// conflated and writes anyway, because the same normalization is what keeps TARGET
/// comparable to BASE.
///
/// Judged per element, by the identity the engine matched it by, rather than per
/// rewritten value: membership is a set over elements, so a date anywhere inside
/// one counts (issue #37), while two elements that still differ elsewhere do not,
/// however equal a value nested in them became. The originals are pooled across
/// both inputs, since membership unions the two arrays and a collapse can fall
/// between them rather than inside either one.
fn lossy_collapses<L: Leaf>(arrays: &[CombinedArray<'_, L>]) -> Vec<Warning<L>> {
    // Collected as plain fields so the sort key is total without matching on a
    // variant the list cannot hold.
    let mut reported: Vec<(DiagnosticPath, Option<String>, usize, usize, &'static str)> =
        Vec::new();
    for array in arrays {
        let Some(because) = array.because else {
            continue;
        };
        let mut originals: HashMap<Identity<'_, L>, HashSet<&Node<L>>> = HashMap::new();
        for (identity, original) in array.target.iter().chain(&array.desired) {
            originals.entry(*identity).or_default().insert(*original);
        }
        let mut survivors: HashMap<Identity<'_, L>, usize> = HashMap::new();
        for identity in &array.survivors {
            *survivors.entry(*identity).or_default() += 1;
        }
        for (identity, distinct) in originals {
            let kept = survivors.get(&identity).copied().unwrap_or(0);
            if distinct.len() < 2 || kept >= distinct.len() {
                continue;
            }
            let (field, value) = identity;
            let key = field.map(|field| render_selector(field, value));
            reported.push((array.path.clone(), key, distinct.len(), kept, because));
        }
    }
    // A `HashMap` iterates in an arbitrary order, and two collapses can share a
    // path, so order on the whole record.
    reported.sort();
    reported
        .into_iter()
        .map(|(path, key, distinct, kept, because)| Warning {
            path,
            kind: WarningKind::ArrayCollapsed {
                key,
                distinct,
                kept,
                because,
            },
        })
        .collect()
}

/// Recount each duplicate warning against what its input held before normalization,
/// and drop the ones normalization manufactured: an element repeats only because
/// normalizing made two originals one, which [`lossy_collapses`] reports instead. A
/// warning about an array the walk did not find keeps the engine's own count.
fn discount_manufactured_repeats<L: Leaf>(
    warnings: &mut Vec<Warning<L>>,
    combined: &[CombinedArray<'_, L>],
) {
    let mut array_at: HashMap<&DiagnosticPath, &CombinedArray<'_, L>> = HashMap::new();
    for array in combined {
        array_at.entry(&array.path).or_insert(array);
    }
    let mut repeats_in = HashMap::new();
    warnings.retain_mut(|w| match &mut w.kind {
        WarningKind::DuplicateCollapsed {
            source,
            matched,
            key,
            held,
            kept,
            ..
        } => {
            if let Some(array) = array_at.get(&w.path) {
                let repeats: &HashMap<_, _> = repeats_in
                    .entry((&array.path, *source))
                    .or_insert_with(|| genuine_repeats(array.origins(*source)));
                if let Some(&times) = repeats.get(&(key.as_deref(), &*matched)) {
                    *held = times;
                }
            }
            // `value_duplicates` reports a loss, so there has to be one: the
            // repeat the file held must still outnumber what survived.
            *held >= 2 && *held > *kept
        }
        _ => true,
    });
}

/// How many times one input's array genuinely held each identity in it: the most any
/// one original repeats among the elements that now share it. The engine sees
/// normalized inputs, so it counts every element normalization made equal as a
/// repeat; the rest of them are a collapse, which [`lossy_collapses`] reports as
/// one.
fn genuine_repeats<'a, L: Leaf>(
    origins: &[(Identity<'a, L>, &'a Node<L>)],
) -> HashMap<Identity<'a, L>, usize> {
    let mut times: HashMap<(Identity<'a, L>, &'a Node<L>), usize> = HashMap::new();
    for &origin in origins {
        *times.entry(origin).or_default() += 1;
    }
    let mut most: HashMap<Identity<'a, L>, usize> = HashMap::new();
    for ((identity, _), count) in times {
        let best = most.entry(identity).or_default();
        *best = (*best).max(count);
    }
    most
}

/// A warning for each scoped `--merge-key` whose path names an array in none of
/// `inputs`, so it applied to nothing -- most often a key copied from a warning in
/// its quoted form. A scope anchors at the document root or at a record of a keyed
/// array, so it counts as used if it names an array from the root or from a record
/// of an array some merge key could match (one with candidate fields at its path);
/// anything stricter would also need the merge's own choice of which arrays it
/// keyed, and a scope whose array exists somewhere is not the mistake this catches.
fn unused_scopes<'a, L: Leaf + 'a>(
    merge_keys: &MergeKeys,
    inputs: impl Iterator<Item = &'a Node<L>>,
) -> Vec<Warning<L>> {
    if merge_keys.scopes_as_given.is_empty() {
        return Vec::new();
    }
    let mut anchors: Vec<&Node<L>> = Vec::new();
    let mut pending: Vec<(&Node<L>, ManagedPath)> = Vec::new();
    for input in inputs {
        anchors.push(input);
        pending.push((input, ManagedPath::new()));
    }
    while let Some((node, path)) = pending.pop() {
        match node {
            Node::Map(map) => {
                for (key, value) in map {
                    let mut child = path.clone();
                    child.push(key.clone());
                    pending.push((value, child));
                }
            }
            Node::Array(elements) if !merge_keys.candidates(&path).is_empty() => {
                for record in elements.iter().filter(|element| element.is_map()) {
                    anchors.push(record);
                    pending.push((record, ManagedPath::new()));
                }
            }
            Node::Array(_) | Node::Leaf(_) => {}
        }
    }
    merge_keys
        .scopes_as_given
        .iter()
        .filter(|(path, _)| {
            !anchors
                .iter()
                .any(|anchor| matches!(anchor.get_path(path), Some(Node::Array(_))))
        })
        .map(|(path, scope)| Warning {
            path: path.iter().cloned().map(Step::Key).collect(),
            kind: WarningKind::UnusedMergeKeyScope {
                scope: scope.clone(),
            },
        })
        .collect()
}

/// The diagnostics for values normalization rewrote in one input. Built here rather
/// than in the codec, which has no idea which of the three inputs it is looking at
/// -- and so that BASE's, which nobody needs, are never built at all.
fn normalization_warnings<L: Leaf>(rewritten: &[Normalized<L>], source: Source) -> Vec<Warning<L>> {
    // A domain snapshotted with `defaults export` stores every date as an `f64`, so
    // one line each runs to hundreds and buries every other diagnostic.
    const SHOWN: usize = 5;
    let mut warnings: Vec<Warning<L>> = rewritten
        .iter()
        .take(SHOWN)
        .map(|n| Warning {
            path: n.path.clone(),
            kind: WarningKind::ValueNormalized {
                source,
                from: n.original.to_string(),
                to: n.value.to_string(),
                because: n.because,
            },
        })
        .collect();
    if let Some(rest) = rewritten.len().checked_sub(SHOWN).filter(|n| *n > 0) {
        warnings.push(Warning {
            path: rewritten[SHOWN].path.clone(),
            kind: WarningKind::MoreValuesNormalized {
                source,
                more: rest,
                because: rewritten[SHOWN].because,
            },
        });
    }
    warnings
}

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
    /// the format's own separator for byte formats (`.` for JSON/YAML/TOML, `:` for
    /// plist), `/` for a directory tree.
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

    /// Settle, across TARGET, DESIRED and BASE, a shape that one input alone leaves
    /// open, before anything compares them. Called once per pass, after
    /// [`Backend::normalize_for_run`], and returns what it has to warn about.
    /// Default: every input's shape is its own.
    fn unify(
        _args: &RunArgs<Self::Flags>,
        _merge_keys: &MergeKeys,
        _target: &mut Node<Self::Leaf>,
        _desired: &mut Node<Self::Leaf>,
        _base: Option<&mut Node<Self::Leaf>>,
    ) -> Result<Vec<Warning<Self::Leaf>>, Error> {
        Ok(Vec::new())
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

    /// The reconcile-run driver: read the three inputs, reconcile, then `--diff` /
    /// `--check` / `--stdout` / apply. Provided -- backends supply only the I/O ends
    /// above; every format shares this spine. Dispatched as `Backend::run`, e.g.
    /// `ByteBackend::<Json>::run(args)` / `Directory::run(args)`.
    ///
    /// A pass whose write finds TARGET changed since it was read starts over from
    /// the new contents, for up to [`PASSES`] passes in all, then refuses. A later
    /// pass that finds TARGET vacant after an earlier one saw it hold something
    /// writes nothing and counts as another change: that is an app caught between
    /// truncating its file and refilling it, and reconciling it as a first apply
    /// would write DESIRED alone over every key the app owns. Such a pass does no
    /// work, so the next follows at once and usually ends the same way.
    fn run(args: &RunArgs<Self::Flags>) -> Result<Outcome, Error> {
        let mut seen_content = false;
        for pass in 1..=PASSES {
            let snapshot = Self::snapshot(args)?;
            let vacant = Self::is_vacant(&snapshot);
            let ended = if seen_content && vacant {
                Pass::TargetEmptied
            } else {
                Self::pass(args, snapshot)?
            };
            seen_content |= !vacant;
            let file = args.target.clone();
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
            emit::<Self::Leaf>(
                &[Warning {
                    path: DiagnosticPath::new(),
                    kind,
                }],
                Self::PATH_SEP,
            );
        }
        Err(Error::TargetKeptChanging {
            path: args.target.clone(),
            passes: PASSES,
        })
    }

    /// One read-reconcile-write pass of [`Backend::run`], from `snapshot`.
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
        let mut unify_warnings = Self::unify(
            args,
            &opts.merge_keys,
            &mut target,
            &mut desired,
            base.as_mut(),
        )?;
        let (result, mut warnings) = reconcile(&target, &desired, base.as_ref(), &opts);
        let inputs = [Some(&target), Some(&desired), base.as_ref()];
        // A scope the format already reported as naming elements it cannot key
        // names something; saying it names nothing would send the user hunting
        // for a typo.
        let unkeyed: Vec<String> = unify_warnings
            .iter()
            .filter_map(|warning| match &warning.kind {
                WarningKind::UnkeyedScope { scope, .. } => Some(scope.clone()),
                _ => None,
            })
            .collect();
        unify_warnings.extend(
            unused_scopes(&opts.merge_keys, inputs.into_iter().flatten())
                .into_iter()
                .filter(|warning| {
                    !matches!(
                        &warning.kind,
                        WarningKind::UnusedMergeKeyScope { scope } if unkeyed.contains(scope)
                    )
                }),
        );
        warnings.splice(0..0, unify_warnings);
        let (target_rewritten_under, desired_rewritten_under) = (
            RewriteReasons::new(&target_risks),
            RewriteReasons::new(&desired_risks),
        );
        // Only normalization can make two elements one that an input distinguished,
        // so a run it left alone has nothing to judge.
        let combined = if target_as_read.is_some() || desired_as_read.is_some() {
            combined_arrays(
                Input {
                    seen: &target,
                    read: target_as_read.as_ref().unwrap_or(&target),
                    rewritten_under: &target_rewritten_under,
                },
                Input {
                    seen: &desired,
                    read: desired_as_read.as_ref().unwrap_or(&desired),
                    rewritten_under: &desired_rewritten_under,
                },
                &result,
                &opts,
            )
        } else {
            Vec::new()
        };
        discount_manufactured_repeats(&mut warnings, &combined);
        // Diagnostics only: none of these change the exit code.
        warnings.extend(normalization_warnings(&desired_risks, Source::Desired));
        warnings.extend(normalization_warnings(&target_risks, Source::Target));
        emit(&warnings, Self::PATH_SEP);
        emit(&lossy_collapses(&combined), Self::PATH_SEP);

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
    const PATH_SEP: &'static str = F::PATH_SEP;

    fn merge_keys(args: &RunArgs<ByteFlags>) -> MergeKeys {
        args.flags.merge_keys.clone()
    }

    fn unify(
        args: &RunArgs<ByteFlags>,
        merge_keys: &MergeKeys,
        target: &mut Node<F::Leaf>,
        desired: &mut Node<F::Leaf>,
        base: Option<&mut Node<F::Leaf>>,
    ) -> Result<Vec<Warning<F::Leaf>>, Error> {
        F::unify(merge_keys, &args.flags.lists, target, desired, base)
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
        _args: &RunArgs<ByteFlags>,
        opts: WriteOpts,
        snapshot: &Option<Vec<u8>>,
        target: &Node<F::Leaf>,
        result: &Node<F::Leaf>,
        _base: Option<&Node<F::Leaf>>,
    ) -> Result<Prepared<Vec<u8>>, Error> {
        let current = snapshot.as_deref().unwrap_or_default();
        emit(
            &F::refuse_on_write(result, target, current, opts)?,
            Self::PATH_SEP,
        );
        let output = F::serialize(result, current, opts)?;
        // A file in another layout than this writer's (compact JSON, an Apple plist
        // that shares objects) is not a change while its value is the result's; a
        // first apply has no value to compare, so its bytes decide.
        let changed = if Self::is_vacant(snapshot) {
            output != current
        } else {
            result != target || F::changes_encoding(current, opts)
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
    use crate::format::json::JsonLeaf;

    fn rendered_normalization_warnings(count: i64) -> Vec<String> {
        let rewritten: Vec<Normalized<JsonLeaf>> = (0..count)
            .map(|i| {
                let mut path = DiagnosticPath::new();
                path.prepend(Step::Key(format!("k{i}")));
                Normalized {
                    path,
                    original: Node::Leaf(JsonLeaf::Int(i)),
                    value: Node::Leaf(JsonLeaf::Int(0)),
                    because: if i == 5 {
                        "the sixth"
                    } else {
                        "an earlier one"
                    },
                }
            })
            .collect();
        normalization_warnings(&rewritten, Source::Target)
            .iter()
            .map(|warning| warning.render("."))
            .collect()
    }

    #[test]
    fn normalization_warnings_show_five_then_summarise_the_rest() {
        let per_value_lines: Vec<String> = (0..5)
            .map(|i| format!("`k{i}` in TARGET: {i} was read as 0 because an earlier one"))
            .collect();
        assert_eq!(rendered_normalization_warnings(5), per_value_lines);

        let six = rendered_normalization_warnings(6);
        assert_eq!(six[..5], per_value_lines);
        assert_eq!(
            six[5..],
            ["1 further values in TARGET were read the same way because the sixth"]
        );

        let seven = rendered_normalization_warnings(7);
        assert_eq!(seven[..5], per_value_lines);
        assert_eq!(
            seven[5..],
            ["2 further values in TARGET were read the same way because the sixth"]
        );
    }

    #[test]
    fn rewrite_reasons_give_the_first_record_under_each_array() {
        let key = |name: &str| Step::Key(name.to_string());
        let record = |path: Vec<Step>, because| Normalized {
            path: path.into_iter().collect(),
            original: Node::Leaf(JsonLeaf::Int(1)),
            value: Node::Leaf(JsonLeaf::Int(0)),
            because,
        };
        let rewritten = [
            record(vec![key("a"), Step::Index(0), key("d")], "first under a"),
            record(vec![key("a"), Step::Index(1), key("d")], "second under a"),
            record(
                vec![key("a"), Step::Index(1), key("sub"), Step::Index(0)],
                "first under a[1].sub",
            ),
        ];
        let reasons = RewriteReasons::new(&rewritten);
        assert_eq!(reasons.under(&[key("a")]), Some("first under a"));
        assert_eq!(
            reasons.under(&[key("a"), Step::Index(1), key("sub")]),
            Some("first under a[1].sub")
        );
        assert_eq!(reasons.under(&[key("b")]), None);
    }

    mod race {
        use std::cell::Cell;
        use std::fs;
        use std::os::unix::fs::symlink;
        use std::path::{Path, PathBuf};

        use clap::Parser;
        use serde_json::{json, Value};

        use super::super::{Backend, ByteBackend, Prepared};
        use crate::error::{Error, Outcome};
        use crate::format::{Json, Normalization, WriteOpts};
        use crate::reconcile::MergeKeys;
        use crate::value::Node;
        use crate::write::WriteOutcome;
        use crate::{ByteFlags, Cli, Command, RunArgs};

        type JsonBackend = ByteBackend<Json>;
        type Leaf = <JsonBackend as Backend>::Leaf;
        type Snapshot = <JsonBackend as Backend>::Snapshot;

        thread_local! {
            static SAVES_LEFT: Cell<usize> = const { Cell::new(0) };
            static SAVE: Cell<Save> = const { Cell::new(Save::NewValue) };
            static WRITES: Cell<usize> = const { Cell::new(0) };
            static SNAPSHOTS: Cell<usize> = const { Cell::new(0) };
        }

        /// What the app's save does to the file TARGET resolves to.
        #[derive(Clone, Copy)]
        enum Save {
            NewValue,
            /// A new file holding the same bytes, renamed into its place.
            SameBytes,
            /// The first half of a save that truncates the file, then refills it.
            Truncate,
        }

        /// The JSON backend with an app that saves TARGET just before each write
        /// replaces it, until it has made `SAVES_LEFT` saves of kind `SAVE`.
        struct AppSavesDuringWrite;

        impl Backend for AppSavesDuringWrite {
            type Leaf = Leaf;
            type Snapshot = Snapshot;
            type Output = Vec<u8>;
            type Flags = ByteFlags;
            type OutputOpts = WriteOpts;
            const PATH_SEP: &'static str = JsonBackend::PATH_SEP;

            fn merge_keys(args: &RunArgs<ByteFlags>) -> MergeKeys {
                JsonBackend::merge_keys(args)
            }

            fn error_desired_absent(path: PathBuf) -> Error {
                JsonBackend::error_desired_absent(path)
            }

            fn error_desired_not_mapping(path: PathBuf) -> Error {
                JsonBackend::error_desired_not_mapping(path)
            }

            fn error_target_not_mapping(path: PathBuf) -> Error {
                JsonBackend::error_target_not_mapping(path)
            }

            fn read(args: &RunArgs<ByteFlags>, path: &Path) -> Result<Option<Node<Leaf>>, Error> {
                JsonBackend::read(args, path)
            }

            fn snapshot(args: &RunArgs<ByteFlags>) -> Result<Snapshot, Error> {
                SNAPSHOTS.set(SNAPSHOTS.get() + 1);
                JsonBackend::snapshot(args)
            }

            fn is_vacant(snapshot: &Snapshot) -> bool {
                JsonBackend::is_vacant(snapshot)
            }

            fn read_target(
                args: &RunArgs<ByteFlags>,
                snapshot: &Snapshot,
            ) -> Result<Option<Node<Leaf>>, Error> {
                JsonBackend::read_target(args, snapshot)
            }

            fn write_opts(args: &RunArgs<ByteFlags>, snapshot: &Snapshot) -> WriteOpts {
                JsonBackend::write_opts(args, snapshot)
            }

            fn normalize_for_run(
                opts: WriteOpts,
                node: &Node<Leaf>,
            ) -> Result<Option<Normalization<Leaf>>, Error> {
                JsonBackend::normalize_for_run(opts, node)
            }

            fn prepare(
                args: &RunArgs<ByteFlags>,
                opts: WriteOpts,
                snapshot: &Snapshot,
                target: &Node<Leaf>,
                result: &Node<Leaf>,
                base: Option<&Node<Leaf>>,
            ) -> Result<Prepared<Vec<u8>>, Error> {
                JsonBackend::prepare(args, opts, snapshot, target, result, base)
            }

            fn apply(
                args: &RunArgs<ByteFlags>,
                snapshot: &Snapshot,
                target: &Node<Leaf>,
                result: &Node<Leaf>,
                output: &Vec<u8>,
            ) -> Result<WriteOutcome, Error> {
                let writes = WRITES.get() + 1;
                WRITES.set(writes);
                if SAVES_LEFT.get() > 0 {
                    SAVES_LEFT.set(SAVES_LEFT.get() - 1);
                    let saved = fs::canonicalize(&args.target).unwrap();
                    match SAVE.get() {
                        Save::NewValue => {
                            fs::write(&saved, format!("{{\"app\": {writes}}}\n")).unwrap();
                        }
                        Save::SameBytes => {
                            let replacement = saved.with_extension("app-save");
                            fs::copy(&saved, &replacement).unwrap();
                            fs::rename(&replacement, &saved).unwrap();
                        }
                        Save::Truncate => fs::write(&saved, "").unwrap(),
                    }
                }
                JsonBackend::apply(args, snapshot, target, result, output)
            }

            fn write_stdout(args: &RunArgs<ByteFlags>, output: &Vec<u8>) -> Result<bool, Error> {
                JsonBackend::write_stdout(args, output)
            }

            fn preflight_write(args: &RunArgs<ByteFlags>) -> Result<(), Error> {
                JsonBackend::preflight_write(args)
            }
        }

        /// A `json` run over a TARGET holding `{"app": 0}` and a DESIRED that
        /// manages one key, with the app set to make `saves` saves of kind `save`.
        fn race(saves: usize, save: Save) -> (tempfile::TempDir, PathBuf, Result<Outcome, Error>) {
            race_from(Some("{\"app\": 0}\n"), saves, save)
        }

        /// [`race`] over a TARGET holding `initial` (`None`: no file).
        fn race_from(
            initial: Option<&str>,
            saves: usize,
            save: Save,
        ) -> (tempfile::TempDir, PathBuf, Result<Outcome, Error>) {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("t.json");
            if let Some(initial) = initial {
                fs::write(&target, initial).unwrap();
            }
            let outcome = run(dir.path(), &target, &[], saves, save);
            (dir, target, outcome)
        }

        fn run(
            dir: &Path,
            target: &Path,
            flags: &[&str],
            saves: usize,
            save: Save,
        ) -> Result<Outcome, Error> {
            SAVES_LEFT.set(saves);
            SAVE.set(save);
            WRITES.set(0);
            SNAPSHOTS.set(0);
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
            AppSavesDuringWrite::run(&args)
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
            let (dir, target, outcome) = race(2, Save::NewValue);

            assert_eq!(outcome.unwrap(), Outcome::Applied);
            assert_eq!(WRITES.get(), 3);
            assert_eq!(json_at(&target), json!({"app": 2, "managed": true}));
            assert_eq!(names(dir.path()), ["d.json", "t.json"]);
        }

        #[test]
        fn an_app_that_keeps_saving_is_refused_after_the_last_pass() {
            let (dir, target, outcome) = race(usize::MAX, Save::NewValue);

            assert!(
                matches!(outcome, Err(Error::TargetKeptChanging { passes: 3, .. })),
                "{outcome:?}"
            );
            assert_eq!(WRITES.get(), 3);
            assert_eq!(json_at(&target), json!({"app": 3}));
            assert_eq!(names(dir.path()), ["d.json", "t.json"]);
        }

        #[test]
        fn a_new_file_holding_the_same_bytes_is_not_a_change() {
            let (_dir, target, outcome) = race(1, Save::SameBytes);

            assert_eq!(outcome.unwrap(), Outcome::Applied);
            assert_eq!(WRITES.get(), 1);
            assert_eq!(json_at(&target), json!({"app": 0, "managed": true}));
        }

        #[test]
        fn a_save_to_the_file_a_followed_link_names_is_reconciled_too() {
            let dir = tempfile::tempdir().unwrap();
            let real = dir.path().join("real.json");
            let link = dir.path().join("t.json");
            fs::write(&real, "{\"app\": 0}\n").unwrap();
            symlink("real.json", &link).unwrap();

            let outcome = run(dir.path(), &link, &["--follow-symlinks"], 1, Save::NewValue);

            assert_eq!(outcome.unwrap(), Outcome::Applied);
            assert_eq!(WRITES.get(), 2);
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(json_at(&real), json!({"app": 1, "managed": true}));
            assert_eq!(names(dir.path()), ["d.json", "real.json", "t.json"]);
        }

        #[test]
        fn a_target_caught_mid_save_empty_is_not_reconciled_as_a_first_apply() {
            let (dir, target, outcome) = race(1, Save::Truncate);

            assert!(
                matches!(outcome, Err(Error::TargetKeptChanging { passes: 3, .. })),
                "{outcome:?}"
            );
            assert_eq!(WRITES.get(), 1);
            assert_eq!(SNAPSHOTS.get(), 3);
            assert_eq!(fs::read(&target).unwrap(), b"");
            assert_eq!(names(dir.path()), ["d.json", "t.json"]);
        }

        #[test]
        fn a_target_vacant_from_the_start_is_a_first_apply_in_one_pass() {
            for initial in [None, Some(""), Some("\n")] {
                let (_dir, target, outcome) = race_from(initial, 0, Save::NewValue);

                assert_eq!(outcome.unwrap(), Outcome::Applied, "{initial:?}");
                assert_eq!(SNAPSHOTS.get(), 1, "{initial:?}");
                assert_eq!(json_at(&target), json!({"managed": true}), "{initial:?}");
            }
        }

        #[test]
        fn a_vacant_target_is_one_a_pass_would_reconcile_as_a_first_apply() {
            let vacant = |bytes: Option<&[u8]>| JsonBackend::is_vacant(&bytes.map(<[u8]>::to_vec));

            assert!(vacant(None));
            assert!(vacant(Some(b"")));
            assert!(vacant(Some(b" \n\t")));
            assert!(!vacant(Some(b"{}")));
            assert!(!vacant(Some(b" {")));
        }
    }
}
