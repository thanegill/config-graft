//! What normalization cost an array merge.
//!
//! Normalizing an input (an XML plist run floors dates) can make two array elements
//! equal, and array membership is a set, so only one survives. Whether that loses
//! anything depends on how the engine matched each array, so the judgement walks
//! the inputs the way the engine did, through [`merge_key_fields`] and [`key_of`],
//! which is why it lives beside the array merge rather than in the run driver.

use std::collections::{HashMap, HashSet};

use super::arrays::{key_of, merge_key_fields};
use super::{reconcile, ManagedPath, Options};
use crate::render::render_selector;
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Source, Step, Warning, WarningKind};

/// One value a format's `normalize_for_run` rewrote, at the path where it sits (an
/// array element by its position): `original` is what the file held, `value` what
/// the run will use. Two array elements that differed only in such a value can no
/// longer both survive, since array membership is a set -- but whether that actually
/// loses anything depends on whether the array is managed at all, which only the run
/// knows. So normalization reports what it rewrote and [`judge`] decides whether to
/// warn. Defined here, beside its reader, so the engine needs nothing from `format`.
pub(crate) struct Normalized<L: Leaf> {
    pub(crate) path: DiagnosticPath,
    pub(crate) original: Node<L>,
    pub(crate) value: Node<L>,
    /// Why the value could not be carried as it stood, completing the normalization
    /// warning (`... was read as X because <because>`) and, when the conflation
    /// costs something, the collapse warning.
    pub(crate) because: &'static str,
}

/// One input of the reconcile: the node the engine saw, the same input as read
/// when normalization rewrote it (`None` when it did not), and what it rewrote.
pub(crate) struct NormalizedInput<'a, L: Leaf> {
    pub(crate) seen: &'a Node<L>,
    pub(crate) original: Option<&'a Node<L>>,
    pub(crate) rewritten: &'a [Normalized<L>],
}

impl<L: Leaf> Clone for NormalizedInput<'_, L> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<L: Leaf> Copy for NormalizedInput<'_, L> {}

/// Reconcile `desired` into `target` against `base`, and gather the warnings a pass
/// prints once its inputs are read: each scoped merge key that matched no array,
/// the reconcile's own warnings, then [`judge`]'s verdict on what normalization
/// cost, which can also recount the reconcile's duplicate warnings.
pub(crate) fn reconcile_and_judge<L: Leaf>(
    target: NormalizedInput<'_, L>,
    desired: NormalizedInput<'_, L>,
    base: Option<&Node<L>>,
    opts: &Options,
) -> (Node<L>, Vec<Warning<L>>) {
    let (result, mut warnings) = reconcile(target.seen, desired.seen, base, opts);
    let inputs = [Some(target.seen), Some(desired.seen), base];
    warnings.splice(
        0..0,
        opts.merge_keys.unused_scopes(inputs.into_iter().flatten()),
    );
    judge(target, desired, &result, opts, &mut warnings);
    (result, warnings)
}

/// Judge what normalizing `target` and `desired` cost the merge that produced
/// `result`. Recounts each duplicate warning in `warnings` against what its input
/// held as read, dropping the repeats normalization manufactured, then appends each
/// input's normalization warnings (DESIRED's first) and, last, each array where
/// normalization made one of more distinct originals than the merge kept.
fn judge<L: Leaf>(
    target: NormalizedInput<'_, L>,
    desired: NormalizedInput<'_, L>,
    result: &Node<L>,
    opts: &Options,
    warnings: &mut Vec<Warning<L>>,
) {
    let (target_rewritten_under, desired_rewritten_under) = (
        RewriteReasons::new(target.rewritten),
        RewriteReasons::new(desired.rewritten),
    );
    // Only normalization can make two elements one that an input distinguished,
    // so a run it left alone has nothing to judge.
    let combined = if target.original.is_some() || desired.original.is_some() {
        combined_arrays(
            WalkedInput {
                seen: target.seen,
                read: target.original.unwrap_or(target.seen),
                rewritten_under: &target_rewritten_under,
            },
            WalkedInput {
                seen: desired.seen,
                read: desired.original.unwrap_or(desired.seen),
                rewritten_under: &desired_rewritten_under,
            },
            result,
            opts,
        )
    } else {
        Vec::new()
    };
    discount_manufactured_repeats(warnings, &combined);
    warnings.extend(normalization_warnings(desired.rewritten, Source::Desired));
    warnings.extend(normalization_warnings(target.rewritten, Source::Target));
    warnings.extend(lossy_collapses(&combined));
}

/// What the engine matched an array element by: `(None, element)` for its whole
/// value, or `(Some(field), value)` for the merge-key field it carries.
type Identity<'a, L> = (Option<&'a str>, &'a Node<L>);

/// One input as the reconcile saw it, beside the same input as it was read and why
/// normalization rewrote anything in it ([`RewriteReasons`]). Normalization rewrites
/// values in place, so `seen` and `read` share a shape and pair off by position.
struct WalkedInput<'a, L: Leaf> {
    seen: &'a Node<L>,
    read: &'a Node<L>,
    rewritten_under: &'a RewriteReasons<'a>,
}

impl<L: Leaf> Clone for WalkedInput<'_, L> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<L: Leaf> Copy for WalkedInput<'_, L> {}

impl<'a, L: Leaf> WalkedInput<'a, L> {
    /// The same input one map key down, if it holds that key.
    fn child(self, key: &str) -> Option<WalkedInput<'a, L>> {
        Some(WalkedInput {
            seen: self.seen.as_map()?.get(key)?,
            read: self.read.as_map()?.get(key)?,
            rewritten_under: self.rewritten_under,
        })
    }

    /// The same input at the element `index` of its array.
    fn element(self, index: usize) -> Option<WalkedInput<'a, L>> {
        match (self.seen, self.read) {
            (Node::Array(seen), Node::Array(read)) => Some(WalkedInput {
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
    target: WalkedInput<'a, L>,
    desired: WalkedInput<'a, L>,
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
    [target, desired]: [WalkedInput<'a, L>; 2],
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

    #[test]
    fn a_duplicate_is_reported_only_while_more_were_held_than_kept() {
        let duplicate = |held, kept| Warning {
            path: DiagnosticPath::new(),
            kind: WarningKind::DuplicateCollapsed {
                source: Source::Target,
                identity: "1".to_string(),
                matched: Node::Leaf(JsonLeaf::Int(1)),
                key: None,
                held,
                kept,
            },
        };
        let mut warnings = vec![duplicate(1, 0), duplicate(2, 2), duplicate(2, 1)];
        discount_manufactured_repeats(&mut warnings, &[]);
        let left: Vec<(usize, usize)> = warnings
            .iter()
            .map(|warning| match warning.kind {
                WarningKind::DuplicateCollapsed { held, kept, .. } => (held, kept),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(left, [(2, 1)]);
    }
}
