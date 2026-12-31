//! What normalization cost an array merge.
//!
//! Normalizing an input (an XML plist run floors dates) can make two array elements
//! equal, and the array merge may then keep only one. Whether that loses anything
//! depends on how the engine matched each array, so the judgement walks the inputs
//! the way the engine did, through [`merge_key_fields`], [`key_of`] and the engine's
//! own [`Pairing`], which is why it lives beside the array merge rather than in
//! the run driver.

use std::collections::{HashMap, HashSet};

use super::arrays::{key_of, merge_key_fields};
use super::pairing::Pairing;
use super::uncarried::uncarried_keys;
use super::{reconcile_paired, ManagedPath, Options};
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Source, Step, Warning, WarningKind};

/// One value a format's `normalize_for_run` rewrote, at the path where it sits (an
/// array element by its position): `original` is what the file held, `value` what
/// the run will use. Two array elements that differed only in such a value are now
/// one repeated, of which the merge may keep fewer -- but whether it does depends on
/// what else holds the array, which only the run knows. So normalization reports what
/// it rewrote and [`judge`] decides whether to warn. Defined here, beside its reader, so
/// the engine needs nothing from `format`.
pub(crate) struct Normalized<L: Leaf> {
    pub(crate) path: DiagnosticPath,
    pub(crate) original: Node<L>,
    pub(crate) value: Node<L>,
    /// Why the value could not be carried as it stood, completing the normalization
    /// warning (`... was read as X because <because>`) and, when the conflation
    /// costs something, the collapse warning.
    pub(crate) because: &'static str,
}

/// How many warnings of a kind there can be one of for each value a run prints before
/// it counts the rest.
const SHOWN: usize = 5;

/// What normalization rewrote in one input: the values a run names, with the one after
/// them, whose reason stands for the rest, and how many there are in all. A domain
/// snapshotted with `defaults export` stores every date as an `f64`, so naming each
/// would bury every other diagnostic, and keeping each one's path would take memory by
/// the square of the file's size.
pub(crate) struct Rewrites<L: Leaf> {
    first: Vec<Normalized<L>>,
    total: usize,
}

impl<L: Leaf> Rewrites<L> {
    pub(crate) fn new() -> Rewrites<L> {
        Rewrites {
            first: Vec::new(),
            total: 0,
        }
    }

    /// Note one more, built by `normalized` only if it is to be kept.
    pub(crate) fn push(&mut self, normalized: impl FnOnce() -> Normalized<L>) {
        if self.first.len() <= SHOWN {
            self.first.push(normalized());
        }
        self.total += 1;
    }
}

/// One input of the reconcile: the node the engine saw, the same input as read
/// when normalization rewrote it (`None` when it did not), and what it rewrote.
pub(crate) struct NormalizedInput<'a, L: Leaf> {
    pub(crate) seen: &'a Node<L>,
    pub(crate) original: Option<&'a Node<L>>,
    pub(crate) rewritten: &'a Rewrites<L>,
}

impl<L: Leaf> Clone for NormalizedInput<'_, L> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<L: Leaf> Copy for NormalizedInput<'_, L> {}

/// Reconcile `desired` into `target` against `base`, and gather the warnings a pass
/// prints once its inputs are read: each scoped merge key that matched no array or
/// no element of one, the reconcile's own warnings, then [`judge`]'s verdict on what
/// normalization cost, which can also recount the reconcile's duplicate warnings.
pub(crate) fn reconcile_and_judge<L: Leaf>(
    target: NormalizedInput<'_, L>,
    desired: NormalizedInput<'_, L>,
    base: Option<&Node<L>>,
    opts: &Options,
) -> (Node<L>, Vec<Warning<L>>, Pairing) {
    let (result, mut warnings, pairing) = reconcile_paired(target.seen, desired.seen, base, opts);
    let inputs = [Some(target.seen), Some(desired.seen), base];
    let mut unmatched = opts.merge_keys.unused_scopes(inputs.into_iter().flatten());
    unmatched.extend(uncarried_keys(target.seen, desired.seen, &pairing, opts));
    warnings.splice(0..0, unmatched);
    judge([target, desired], &result, &pairing, opts, &mut warnings);
    for source in [Source::Target, Source::Desired] {
        count_past_shown(
            &mut warnings,
            |kind| matches!(kind, WarningKind::DuplicateCollapsed { source: of, .. } if *of == source),
            |more| WarningKind::MoreDuplicatesCollapsed { source, more },
        );
    }
    count_past_shown(
        &mut warnings,
        |kind| matches!(kind, WarningKind::UnmatchedRecords { .. }),
        |more| WarningKind::MoreUnmatchedRecords { more },
    );
    count_past_shown(
        &mut warnings,
        |kind| matches!(kind, WarningKind::ArrayCollapsed { .. }),
        |more| WarningKind::MoreArraysCollapsed { more },
    );
    (result, warnings, pairing)
}

/// Put what `rest` says of their number in place of all but the first [`SHOWN`]
/// warnings `one_of` picks, a kind there can be one of for each value in the file.
fn count_past_shown<L: Leaf>(
    warnings: &mut Vec<Warning<L>>,
    one_of: impl Fn(&WarningKind<L>) -> bool,
    rest: impl FnOnce(usize) -> WarningKind<L>,
) {
    let picked = warnings.iter().filter(|w| one_of(&w.kind)).count();
    let Some(more) = picked.checked_sub(SHOWN).filter(|more| *more > 0) else {
        return;
    };
    let mut seen = 0;
    let mut after_shown = 0;
    let mut index = 0;
    warnings.retain(|warning| {
        let picked = one_of(&warning.kind);
        seen += usize::from(picked);
        let keep = !picked || seen <= SHOWN;
        index += usize::from(keep);
        if picked && keep {
            after_shown = index;
        }
        keep
    });
    warnings.insert(
        after_shown,
        Warning {
            path: DiagnosticPath::new(),
            kind: rest(more),
        },
    );
}

/// Judge what normalizing `target` and `desired` cost the merge that produced
/// `result`. Recounts each duplicate warning in `warnings` against what its input
/// held as read, dropping the repeats normalization manufactured, then appends each
/// input's normalization warnings (DESIRED's first) and, last, each array where
/// normalization made one of more distinct originals than the merge kept.
fn judge<L: Leaf>(
    [target, desired]: [NormalizedInput<'_, L>; 2],
    result: &Node<L>,
    pairing: &Pairing,
    opts: &Options,
    warnings: &mut Vec<Warning<L>>,
) {
    let mut collapses = Vec::new();
    // Only normalization can make two elements one that an input distinguished,
    // so a run it left alone has nothing to judge.
    if target.original.is_some() || desired.original.is_some() {
        let mut repeats_at: HashMap<DiagnosticPath, Vec<usize>> = HashMap::new();
        for (index, warning) in warnings.iter().enumerate() {
            if matches!(warning.kind, WarningKind::DuplicateCollapsed { .. }) {
                repeats_at
                    .entry(warning.path.clone())
                    .or_default()
                    .push(index);
            }
        }
        walk_combined(
            [target, desired].map(WalkedInput::new),
            result,
            Some(pairing),
            opts,
            &mut ManagedPath::new(),
            &mut DiagnosticPath::new(),
            &mut |path, array| {
                for index in repeats_at.remove(path).unwrap_or_default() {
                    recount_repeat(&mut warnings[index], array);
                }
                collapses.extend(lossy_collapses(path, array));
            },
        );
    }
    drop_manufactured_repeats(warnings);
    warnings.extend(normalization_warnings(desired.rewritten, Source::Desired));
    warnings.extend(normalization_warnings(target.rewritten, Source::Target));
    // A `HashMap` found them in an arbitrary order, and two can share a path, so order
    // on the whole record.
    collapses.sort();
    warnings.extend(collapses.into_iter().map(Collapse::warning));
}

/// What the engine matched an array element by: `(None, element)` for its whole
/// value, or `(Some(field), value)` for the merge-key field it carries.
type Identity<'a, L> = (Option<&'a [String]>, &'a Node<L>);

/// One input as the reconcile saw it, beside the same input as it was read and why
/// normalization rewrote it, if it did. Normalization rewrites values in place, so
/// `seen` and `read` share a shape and pair off by position.
struct WalkedInput<'a, L: Leaf> {
    seen: &'a Node<L>,
    read: &'a Node<L>,
    because: Option<&'static str>,
}

impl<L: Leaf> Clone for WalkedInput<'_, L> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<L: Leaf> Copy for WalkedInput<'_, L> {}

impl<'a, L: Leaf> WalkedInput<'a, L> {
    fn new(input: NormalizedInput<'a, L>) -> WalkedInput<'a, L> {
        WalkedInput {
            seen: input.seen,
            read: input.original.unwrap_or(input.seen),
            because: input.rewritten.first.first().map(|first| first.because),
        }
    }

    /// The same input one map key down, if it holds that key.
    fn child(self, key: &str) -> Option<WalkedInput<'a, L>> {
        Some(WalkedInput {
            seen: self.seen.as_map()?.get(key)?,
            read: self.read.as_map()?.get(key)?,
            ..self
        })
    }

    /// The same input at the element `index` of its array.
    fn element(self, index: usize) -> Option<WalkedInput<'a, L>> {
        match (self.seen, self.read) {
            (Node::Array(seen), Node::Array(read)) => Some(WalkedInput {
                seen: seen.get(index)?,
                read: read.get(index)?,
                ..self
            }),
            _ => None,
        }
    }

    /// Why normalization rewrote something here, at any depth; `None` when it did not.
    fn rewritten(self) -> Option<&'static str> {
        self.because
            .filter(|_| !std::ptr::eq(self.seen, self.read) && self.seen != self.read)
    }
}

/// An array the reconcile combined out of TARGET's and DESIRED's, in which
/// normalization rewrote something and so may have made two elements one. Per input,
/// each element's identity as the engine matched it, beside what that identity was as
/// read: the whole element, or its merge-key field's value.
struct CombinedArray<'a, L: Leaf> {
    target: Vec<(Identity<'a, L>, &'a Node<L>)>,
    desired: Vec<(Identity<'a, L>, &'a Node<L>)>,
    /// The identity of each element of the result.
    survivors: Vec<Identity<'a, L>>,
    /// Why normalization rewrote what it did.
    because: &'static str,
}

impl<'a, L: Leaf> CombinedArray<'a, L> {
    fn origins(&self, source: Source) -> &[(Identity<'a, L>, &'a Node<L>)] {
        match source {
            Source::Target => &self.target,
            Source::Desired => &self.desired,
        }
    }
}

/// Calls `visit` on each array the reconcile combined out of TARGET's and DESIRED's in
/// which normalization rewrote something, with where a warning about it points. Found
/// by walking both inputs and the result in step the way the engine walked them:
/// through the map keys both inputs hold and, under `--merge-key`, into each record the
/// two inputs share, which the engine merges field by field. Nothing else descends into
/// an element: the engine takes one whole, so an array inside it is never combined with
/// anything, and its position in the result says nothing about which input element it
/// came from.
///
/// `pairing` says which records the engine paired here, `scope` is the path merge-key
/// candidates are looked up by, which restarts inside a keyed record as the engine's
/// does, and `path` where a warning about this level points. An array is judged as it is
/// found, so no path is kept but theirs.
fn walk_combined<'a, L: Leaf>(
    [target, desired]: [WalkedInput<'a, L>; 2],
    result: &'a Node<L>,
    pairing: Option<&Pairing>,
    opts: &'a Options,
    scope: &mut ManagedPath,
    path: &mut DiagnosticPath,
    visit: &mut dyn FnMut(&DiagnosticPath, &CombinedArray<'a, L>),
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
                let below = pairing.and_then(|pairing| pairing.key(key));
                walk_combined([target, desired], result, below, opts, scope, path, visit);
                scope.pop();
                path.pop();
            }
        }
        (Node::Array(target_seen), Node::Array(desired_seen), Node::Array(result_seen)) => {
            let keys = merge_key_fields(target_seen, desired_seen, opts, scope);
            if let Some(because) = target.rewritten().or_else(|| desired.rewritten()) {
                let identify = |element: &'a Node<L>| match keys {
                    None => Some((None, element)),
                    Some(keys) => key_of(element, keys).map(|(field, value)| (Some(field), value)),
                };
                let origins = |input: WalkedInput<'a, L>| -> Vec<(Identity<'a, L>, &'a Node<L>)> {
                    let (Node::Array(seen), Node::Array(read)) = (input.seen, input.read) else {
                        return Vec::new();
                    };
                    seen.iter()
                        .zip(read)
                        .filter_map(|(seen, read)| {
                            let identity = identify(seen)?;
                            let original = match identity.0 {
                                None => read,
                                Some(field) => read.get_path(field)?,
                            };
                            Some((identity, original))
                        })
                        .collect()
                };
                let array = CombinedArray {
                    target: origins(target),
                    desired: origins(desired),
                    survivors: result_seen.iter().filter_map(identify).collect(),
                    because,
                };
                visit(path, &array);
            }

            let Some(keys) = keys else { return };
            for record in pairing.map_or(&[][..], Pairing::records) {
                let survivor = &result_seen[record.result];
                let (field, value) = key_of(survivor, keys).expect("a paired record is keyed");
                let (Some(target), Some(desired)) = (
                    target.element(record.target),
                    desired.element(record.desired),
                ) else {
                    continue;
                };
                path.push(Step::Selector {
                    field: field.to_vec(),
                    value: value.to_string(),
                });
                walk_combined(
                    [target, desired],
                    survivor,
                    record.below(),
                    opts,
                    &mut ManagedPath::new(),
                    path,
                    visit,
                );
                path.pop();
            }
        }
        _ => {}
    }
}

/// An array where normalization made one of more distinct values than the merge kept.
/// Plain fields, in the order the warnings are sorted by.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Collapse {
    path: DiagnosticPath,
    /// The merge-key field and its value, for an array matched by key.
    key: Option<(Vec<String>, String)>,
    distinct: usize,
    kept: usize,
    because: &'static str,
}

impl Collapse {
    fn warning<L: Leaf>(self) -> Warning<L> {
        Warning {
            path: self.path,
            kind: WarningKind::ArrayCollapsed {
                key: self.key,
                distinct: self.distinct,
                kept: self.kept,
                because: self.because,
            },
        }
    }
}

/// Where normalization conflated values an input distinguished in the array at `path`
/// and the reconcile then kept fewer of them than there were distinct originals.
///
/// Normalizing can make two array elements equal (an XML plist run floors dates, so
/// two instants under a second apart become one value), and where both sides changed
/// the array the merge keeps one of them. This is diagnostic, not fatal: the run
/// reports what it conflated and writes anyway, because the same normalization is
/// what keeps TARGET comparable to BASE.
///
/// Judged per element, by the identity the engine matched it by, rather than per
/// rewritten value: the merge keeps or drops whole elements, so a date anywhere
/// inside one counts (issue #37), while two elements that still differ elsewhere do
/// not, however equal a value nested in them became. The originals are pooled across
/// both inputs, since membership unions the two arrays and a collapse can fall
/// between them rather than inside either one.
fn lossy_collapses<L: Leaf>(path: &DiagnosticPath, array: &CombinedArray<'_, L>) -> Vec<Collapse> {
    let mut originals: HashMap<Identity<'_, L>, HashSet<&Node<L>>> = HashMap::new();
    for (identity, original) in array.target.iter().chain(&array.desired) {
        originals.entry(*identity).or_default().insert(*original);
    }
    let mut survivors: HashMap<Identity<'_, L>, usize> = HashMap::new();
    for identity in &array.survivors {
        *survivors.entry(*identity).or_default() += 1;
    }
    originals
        .into_iter()
        .filter_map(|(identity, distinct)| {
            let kept = survivors.get(&identity).copied().unwrap_or(0);
            if distinct.len() < 2 || kept >= distinct.len() {
                return None;
            }
            let (field, value) = identity;
            Some(Collapse {
                path: path.clone(),
                key: field.map(|field| (field.to_vec(), value.to_string())),
                distinct: distinct.len(),
                kept,
                because: array.because,
            })
        })
        .collect()
}

/// Drop each duplicate warning that [`recount_repeat`] left with no loss to report: a
/// repeat normalization made, which the file never held, or held no more often than the
/// result does.
fn drop_manufactured_repeats<L: Leaf>(warnings: &mut Vec<Warning<L>>) {
    warnings.retain(|warning| match warning.kind {
        WarningKind::DuplicateCollapsed { held, kept, .. } => held >= 2 && held > kept,
        _ => true,
    });
}

/// Recount a duplicate warning about `array` against what its input held before
/// normalization: an element can repeat only because normalizing made two originals
/// one, which [`lossy_collapses`] reports instead.
fn recount_repeat<L: Leaf>(warning: &mut Warning<L>, array: &CombinedArray<'_, L>) {
    let WarningKind::DuplicateCollapsed {
        source,
        matched,
        key,
        held,
        ..
    } = &mut warning.kind
    else {
        return;
    };
    let repeats = genuine_repeats(array.origins(*source));
    if let Some(&times) = repeats.get(&(key.as_deref(), &*matched)) {
        *held = times;
    }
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

/// The diagnostics for values normalization rewrote in one input. Built here rather
/// than in the codec, which has no idea which of the three inputs it is looking at
/// -- and so that BASE's, which nobody needs, are never built at all.
fn normalization_warnings<L: Leaf>(rewritten: &Rewrites<L>, source: Source) -> Vec<Warning<L>> {
    let mut warnings: Vec<Warning<L>> = rewritten
        .first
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
    if let Some(next) = rewritten.first.get(SHOWN) {
        warnings.push(Warning {
            path: next.path.clone(),
            kind: WarningKind::MoreValuesNormalized {
                source,
                more: rewritten.total - SHOWN,
                because: next.because,
            },
        });
    }
    warnings
}

#[cfg(test)]
mod tests;
