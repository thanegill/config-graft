//! The array merge of the reconcile engine.
//!
//! `deep_merge` delegates every array-vs-array case here, which reconciles element
//! membership three-way against BASE and orders the survivors move-aware. It
//! matches elements by whole value by default, or -- when a key field is configured
//! and every element of both sides is an object carrying it -- by that key,
//! deep-merging the matched records.
//!
//! A value an input repeats is matched by its count too: the second `0` of one input is
//! the second `0` of another. So repeats merge like any other element, except where
//! both sides changed the array, which drops them first
//! ([`Identified::drop_contested_repeats`]). A key DESIRED holds several records of says
//! of none which it is, so those are matched by whole value too
//! ([`Identified::tell_declared_repeats_apart`]).

use super::pairing::Pairing;
use super::{reconcile_paired, ManagedPath, MergeKeys, Options};
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Element as NamedElement, Source, Step, Warning, WarningKind};
use std::borrow::Cow;
use std::cell::LazyCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Merge a TARGET array with a DESIRED array three-way against `base`, returning
/// the new element list, any [`Warning`]s (each with a path *relative to* this array --
/// empty for a contradictory reorder of the array itself, a `[field=value]` element
/// selector for a conflict nested inside a keyed record), and which records of the two
/// it paired. BASE elements only matter when BASE is itself an array here; anything
/// else (absent / type change) leaves membership a plain two-way union. `path` is this
/// array's full object-key path from the reconcile root -- used to resolve per-path
/// merge keys.
pub(super) fn combine<L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    base: Option<&Node<L>>,
    opts: &Options,
    path: &ManagedPath,
) -> (Vec<Node<L>>, Vec<Warning<L>>, Pairing) {
    let base_arr: &[Node<L>] = match base {
        Some(Node::Array(b)) => b,
        _ => &[],
    };
    ordered_merge(
        target,
        desired,
        base_arr,
        opts,
        merge_key_fields(target, desired, opts, path),
    )
}

/// The merge-key fields the merge matches the elements of these two arrays by, or
/// `None` when it matches them by whole value: keyed only with a candidate
/// configured for the array at `path` and carried by every element of both sides.
/// It applies [`MergeKeys::keyed_by`](super::MergeKeys::keyed_by) to both sides, and
/// the collapse check in [`super::collapse`] calls it too, so the check sees each
/// array matched exactly as the engine matched it.
pub(super) fn merge_key_fields<'o, L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    opts: &'o Options,
    path: &ManagedPath,
) -> Option<&'o [ManagedPath]> {
    opts.merge_keys.keyed_by(path, |keys| {
        all_keyed(target, keys) && all_keyed(desired, keys)
    })
}

/// Move-aware three-way merge of two arrays via a generalized topological sort
/// (GTS). Elements are matched by **identity** -- the whole value by default, or,
/// when [`merge_key_fields`] found `keys`, the first of them each element carries (a
/// keyed record). Copies of one value are matched by how many come before them, and so
/// are the records of a key DESIRED holds several of, each by its whole value. Records
/// matched by key are three-way *merged* (fields reconciled); value-matched elements
/// are taken as TARGET spells them. Returns the ordered survivors, any [`Warning`]s --
/// a contradictory reorder of this array, those from inside a merged record, with a
/// `[field=value]` selector prepended to their path so it locates down to the record
/// (`[name="web"].tags`), each repeat dropped and each key whose records it left unsure
/// -- and which records it paired.
fn ordered_merge<L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    base: &[Node<L>],
    opts: &Options,
    keys: Option<&[ManagedPath]>,
) -> (Vec<Node<L>>, Vec<Warning<L>>, Pairing) {
    let mut inputs = Identified::new(target, desired, base, keys);
    let held = inputs.held();
    let (target_held, desired_held) = (inputs.target.clone(), inputs.desired.clone());
    if keys.is_some() {
        inputs.keep_one_of_each_declared_once(&held);
        inputs.drop_contested_repeats_of_undeclared(&held);
        inputs.tell_declared_repeats_apart(&held, [target, desired, base]);
    } else {
        inputs.take_a_shortened_target_as_applied();
        inputs.drop_contested_repeats();
    }
    let elements = Elements::new(&inputs);
    let mut survivors = elements.survivors(target, base, &inputs.held(), opts, keys.is_some());
    inputs.restore_shortened_keys(
        &elements,
        &mut survivors,
        &held,
        [target, desired, base],
        opts,
    );

    let mut kept = vec![0; held.target.len()];
    let mut place = vec![None; elements.all.len()];
    let mut merged: Vec<Cow<'_, Node<L>>> = Vec::with_capacity(survivors.len());
    let mut paired = Vec::new();
    for (index, &survivor) in survivors.iter().enumerate() {
        let element = &elements.all[survivor];
        place[survivor] = Some(index);
        kept[inputs.key[element.identity]] += 1;
        merged.push(match (element.target, element.desired) {
            (Some(t), Some(d)) if keys.is_some() && !inputs.is_by_value(element.identity) => {
                let (record, warnings, pairing) = reconcile_paired(
                    &target[t],
                    &desired[d],
                    element.base.map(|b| &base[b]),
                    opts,
                );
                paired.push((index, [t, d], warnings, pairing));
                Cow::Owned(record)
            }
            (Some(t), _) => Cow::Borrowed(&target[t]),
            (None, Some(d)) => Cow::Borrowed(&desired[d]),
            (None, None) => unreachable!("a survivor comes from target or desired"),
        });
    }

    let removed_from_target = |identity: usize| {
        if opts.prune {
            held.base[identity].saturating_sub(held.desired[identity])
        } else {
            0
        }
    };
    // Copies matched by value are all alike, but records under one key are not: only
    // one that is still BASE's is a removal, and any other the merge drops is lost.
    let removed_records = LazyCell::new(|| {
        let base_records: HashSet<&Node<L>> = base.iter().collect();
        let mut dropped = vec![true; target.len()];
        for t in survivors.iter().filter_map(|&s| elements.all[s].target) {
            dropped[t] = false;
        }
        let mut removed = vec![0; held.target.len()];
        for &(identity, t) in &target_held {
            removed[identity] += usize::from(dropped[t] && base_records.contains(&target[t]));
        }
        removed
    });
    let placed = |seq: &[usize]| seq.iter().filter_map(|&e| place[e]).collect();
    let (mut out, order, conflicts) = assemble(
        merged,
        placed(&elements.target),
        placed(&elements.desired),
        placed(&elements.base),
    );

    let mut warnings = Vec::new();
    if !conflicts.is_empty() {
        let name = |&index: &usize| {
            let element = &elements.all[survivors[index]];
            let (source, index, value) = match (element.target, element.desired) {
                (Some(t), _) => (Source::Target, t, &target[t]),
                (None, d) => {
                    let d = d.expect("a survivor comes from target or desired");
                    (Source::Desired, d, &desired[d])
                }
            };
            match keys {
                None => NamedElement::At {
                    source,
                    index,
                    value: value.clone(),
                },
                Some(keys) => {
                    let (field, value) =
                        key_of(value, keys).expect("gated: every element of both sides is keyed");
                    NamedElement::Keyed {
                        field: field.to_vec(),
                        value: value.clone(),
                    }
                }
            }
        };
        warnings.push(Warning {
            path: DiagnosticPath::new(),
            kind: WarningKind::ContradictoryReorder {
                elements: conflicts.iter().map(name).collect(),
            },
        });
    }

    let mut place_of = vec![0; order.len()];
    for (result, &index) in order.iter().enumerate() {
        place_of[index] = result;
    }
    if keys.is_none()
        && inputs.is_shortened_desired(&order, &desired_held, |index| {
            elements.all[survivors[index]].identity
        })
    {
        // As the next run would, for which this is DESIRED's array as an earlier version
        // left it.
        out = in_targets_spelling(&target_held, &desired_held, [target, desired]);
        kept.clone_from(&held.desired);
    }
    let mut pairing = Pairing::default();
    for (index, [t, d], nested, below) in paired {
        for mut warning in nested {
            let (field, key) =
                identity_of(&target[t], keys).expect("gated: every target element is keyed");
            warning.path.prepend(Step::Selector {
                field: field.to_vec(),
                value: key.to_string(),
            });
            warnings.push(warning);
        }
        pairing.push([place_of[index], t, d], below);
    }
    pairing.settle();

    warnings.extend(dropped_repeats(
        Source::Target,
        target,
        &target_held,
        keys,
        &held,
        &kept,
        |identity| match (removed_from_target(identity), keys) {
            (0, _) => 0,
            (removed, None) => removed,
            (removed, Some(_)) => removed.min(removed_records[identity]),
        },
    ));
    warnings.extend(dropped_repeats(
        Source::Desired,
        desired,
        &desired_held,
        keys,
        &held,
        &kept,
        |identity| held.base[identity].saturating_sub(held.target[identity]),
    ));
    let unmatched = inputs.unmatched(&elements, |element| place[element].is_some());
    for &(identity, t) in &inputs.first_copies(&target_held, |_| true) {
        if !unmatched.contains(&identity) {
            continue;
        }
        let (field, key) =
            identity_of(&target[t], keys).expect("gated: every target element is keyed");
        warnings.push(Warning {
            path: DiagnosticPath::new(),
            kind: WarningKind::UnmatchedRecords {
                key: key.clone(),
                field: field.to_vec(),
            },
        });
    }
    (out, warnings, pairing)
}

/// An element: the number of its identity, and its index in its input.
type Numbered = (usize, usize);

/// The three inputs of a merge with their elements' identities numbered. Hashing an
/// element is what a long array spends its time on (a JSON number hashes by the
/// value its literal denotes), so each is hashed here once and the merge works on
/// the numbers.
struct Identified {
    /// For each identity, that of its key: itself, but for a record matched by its whole
    /// value though the array is keyed.
    key: Vec<usize>,
    target: Vec<Numbered>,
    desired: Vec<Numbered>,
    base: Vec<Numbered>,
}

impl Identified {
    fn new<L: Leaf>(
        target: &[Node<L>],
        desired: &[Node<L>],
        base: &[Node<L>],
        keys: Option<&[ManagedPath]>,
    ) -> Self {
        // An upper bound on the identities, so the map never grows: growing hashes
        // every entry again.
        let mut number_of: HashMap<Ident<'_, L>, usize> =
            HashMap::with_capacity(target.len() + desired.len() + base.len());
        let mut distinct = 0;
        let mut numbered = Vec::with_capacity(3);
        for input in [target, desired, base] {
            let mut numbers = Vec::with_capacity(input.len());
            for (index, element) in input.iter().enumerate() {
                // A BASE element that carries no key is like no other.
                let number = match identity_of(element, keys) {
                    Some(identity) => *number_of.entry(identity).or_insert(distinct),
                    None => distinct,
                };
                distinct = distinct.max(number + 1);
                numbers.push((number, index));
            }
            numbered.push(numbers);
        }
        let [target, desired, base] =
            <[Vec<Numbered>; 3]>::try_from(numbered).expect("one for each input");
        Identified {
            key: (0..distinct).collect(),
            target,
            desired,
            base,
        }
    }

    /// Whether an identity is a record's whole value though the array is keyed.
    fn is_by_value(&self, identity: usize) -> bool {
        self.key[identity] != identity
    }

    /// How many times each input holds each identity.
    fn held(&self) -> Held {
        Held {
            target: self.tally(&self.target),
            desired: self.tally(&self.desired),
            base: self.tally(&self.base),
        }
    }

    /// How many times `seq` holds each identity.
    fn tally(&self, seq: &[Numbered]) -> Vec<usize> {
        let mut held = vec![0; self.key.len()];
        for &(identity, _) in seq {
            held[identity] += 1;
        }
        held
    }

    /// Keep only the first of TARGET's and BASE's records under each key DESIRED holds
    /// once. A key names one record where DESIRED says there is one, and a second is
    /// most often what a run that matched the array by value left behind.
    fn keep_one_of_each_declared_once(&mut self, held: &Held) {
        let once = |identity: usize| held.desired[identity] == 1;
        self.target = self.first_copies(&self.target, once);
        self.base = self.first_copies(&self.base, once);
    }

    /// Match the records of each key DESIRED holds several of by their whole values: the
    /// key does not say which is which, and a guess could put what the app wrote in one
    /// record beside another's fields.
    fn tell_declared_repeats_apart<L: Leaf>(&mut self, held: &Held, inputs: [&[Node<L>]; 3]) {
        let repeated = |identity: usize| held.desired[identity] > 1;
        let key = &mut self.key;
        let mut number_of: HashMap<(usize, &Node<L>), usize> = HashMap::new();
        for (seq, input) in [&mut self.target, &mut self.desired, &mut self.base]
            .into_iter()
            .zip(inputs)
        {
            for (identity, index) in seq.iter_mut().filter(|(identity, _)| repeated(*identity)) {
                let of_key = *identity;
                *identity = *number_of
                    .entry((of_key, &input[*index]))
                    .or_insert_with(|| {
                        key.push(of_key);
                        key.len() - 1
                    });
            }
        }
    }

    /// Up to 0.1.1 a run kept one record under a key, so where TARGET holds just one, or
    /// the merge would leave just one, those DESIRED still declares were cut rather than
    /// deleted: put them among the `survivors`, all but the one TARGET's was made from.
    /// Where TARGET's is still BASE's but for repeats cut inside it too, take it out, and
    /// DESIRED's own takes its place.
    fn restore_shortened_keys<L: Leaf>(
        &self,
        elements: &Elements,
        survivors: &mut Vec<usize>,
        held: &Held,
        [target, desired, base]: [&[Node<L>]; 3],
        opts: &Options,
    ) {
        let key_of = |&element: &usize| {
            let identity = elements.all[element].identity;
            self.is_by_value(identity).then(|| self.key[identity])
        };
        let mut left: HashMap<usize, Vec<usize>> = HashMap::new();
        for element in elements.desired.iter().chain(&elements.target) {
            if let Some(key) = key_of(element) {
                left.entry(key).or_default();
            }
        }
        for element in survivors.iter() {
            if let Some(key) = key_of(element) {
                left.entry(key).or_default().push(*element);
            }
        }
        left.retain(|&key, left| held.target[key] == 1 || left.len() == 1);
        if left.is_empty() {
            return;
        }

        // The record of TARGET's own under each key that DESIRED does not hold as it is.
        let own: HashMap<usize, &Node<L>> = left
            .iter()
            .filter_map(|(&key, left)| {
                let elements = left.iter().map(|&element| &elements.all[element]);
                let mut own = elements.filter(|element| element.desired.is_none());
                own.find_map(|element| Some((key, &target[element.target?])))
            })
            .collect();
        let mut taken_out: HashSet<usize> = HashSet::new();
        for element in &elements.base {
            let (Some(key), Some(b)) = (key_of(element), elements.all[*element].base) else {
                continue;
            };
            let is_cut = |record: &Node<L>| {
                record_without_repeats(&base[b], &opts.merge_keys).as_ref() == Some(record)
            };
            // Without a prune nothing goes but what DESIRED holds whole.
            let may_go = opts.prune || elements.all[*element].desired.is_some();
            if may_go
                && left.contains_key(&key)
                && own.get(&key).is_some_and(|record| is_cut(record))
            {
                taken_out.insert(key);
            }
        }
        survivors.retain(|element| {
            let is_targets = elements.all[*element].target.is_some();
            !(is_targets && key_of(element).is_some_and(|key| taken_out.contains(&key)))
        });

        let mut in_result = vec![false; elements.all.len()];
        for &element in survivors.iter() {
            in_result[element] = true;
        }
        let mut restored: Vec<usize> = Vec::new();
        for &element in &elements.desired {
            if !in_result[element] && key_of(&element).is_some_and(|key| left.contains_key(&key)) {
                restored.push(element);
            }
        }
        let mut origin_of: HashMap<usize, usize> = HashMap::new();
        for element in &restored {
            let (Some(key), Some(d)) = (key_of(element), elements.all[*element].desired) else {
                continue;
            };
            let is_origin = !taken_out.contains(&key)
                && own
                    .get(&key)
                    .is_some_and(|record| holds(record, &desired[d]));
            if is_origin {
                let identity = elements.all[*element].identity;
                origin_of.entry(key).or_insert(identity);
            }
        }
        // Of equal ones the last stays out: the next run numbers the others from the first.
        let mut left_out: HashMap<usize, usize> = HashMap::new();
        for &element in &restored {
            let identity = elements.all[element].identity;
            if origin_of.get(&self.key[identity]) == Some(&identity) {
                left_out.insert(identity, element);
            }
        }
        restored.retain(|&element| left_out.get(&elements.all[element].identity) != Some(&element));
        survivors.extend(restored);
    }

    /// The keys DESIRED holds several records of where it added one while one the app
    /// wrote something in matches none of DESIRED's: the two may be one record. Not
    /// where each of the app's can be one that DESIRED still declares and TARGET no
    /// longer holds, and DESIRED changed none.
    fn unmatched(&self, elements: &Elements, survives: impl Fn(usize) -> bool) -> BTreeSet<usize> {
        #[derive(Default)]
        struct Changes {
            added: bool,
            written: usize,
            edited: usize,
            replaced: bool,
        }
        let in_base = self.tally(&self.base);
        let mut changes: BTreeMap<usize, Changes> = BTreeMap::new();
        for (index, element) in elements.all.iter().enumerate() {
            if !self.is_by_value(element.identity) {
                continue;
            }
            let changes = changes.entry(self.key[element.identity]).or_default();
            match (element.target, element.desired, element.base) {
                (Some(_), None, None) if survives(index) => {
                    changes.written += usize::from(in_base[element.identity] == 0);
                }
                (None, Some(_), _) if survives(index) => changes.added = true,
                (None, Some(_), _) => changes.edited += 1,
                (None, None, Some(_)) => changes.replaced = true,
                _ => {}
            }
        }
        changes
            .into_iter()
            .filter(|(_, c)| c.added && c.written > 0 && (c.replaced || c.written > c.edited))
            .map(|(key, _)| key)
            .collect()
    }

    /// Up to 0.1.1 a run cut an array's repeats, so a TARGET that is BASE's array with
    /// each element once counts as unchanged by the app, as if BASE held each once too.
    fn take_a_shortened_target_as_applied(&mut self) {
        let once = self.first_copies(&self.base, |_| true);
        if once.len() < self.base.len() && same_identities(&once, &self.target) {
            self.base = once;
        }
    }

    /// Whether the result, whose elements `order` gives, is `desired` with each element
    /// once where that repeats some.
    fn is_shortened_desired(
        &self,
        order: &[usize],
        desired: &[Numbered],
        identity: impl Fn(usize) -> usize,
    ) -> bool {
        let once = self.first_copies(desired, |_| true);
        once.len() < desired.len()
            && once.len() == order.len()
            && (once.iter().zip(order)).all(|(&(wanted, _), &index)| wanted == identity(index))
    }

    /// Whether both sides changed the array since BASE and TARGET lacks some of what
    /// DESIRED holds. Where only one side changed it, the other has no say in what it
    /// repeats, and where TARGET holds all DESIRED does, as after a run that brought it
    /// in, there is nothing to add.
    fn is_contested(&self) -> bool {
        let (in_target, in_desired) = (self.tally(&self.target), self.tally(&self.desired));
        !self.is_base(&self.target)
            && !self.is_base(&self.desired)
            && in_target
                .iter()
                .zip(&in_desired)
                .any(|(held, wanted)| held < wanted)
    }

    fn is_base(&self, seq: &[Numbered]) -> bool {
        same_identities(seq, &self.base)
    }

    /// `seq` without what it repeats, of the identities `once` picks.
    fn first_copies(&self, seq: &[Numbered], once: impl Fn(usize) -> bool) -> Vec<Numbered> {
        let mut seen = vec![false; self.key.len()];
        seq.iter()
            .copied()
            .filter(|&(identity, _)| {
                !std::mem::replace(&mut seen[identity], true) || !once(identity)
            })
            .collect()
    }

    /// Drop what TARGET and DESIRED repeat where the array
    /// [`is_contested`](Self::is_contested), since nothing then says which of two counts
    /// of one value is meant.
    ///
    /// Where TARGET differs from BASE only by repeats, dropping them leaves it
    /// unchanged, so DESIRED keeps its own, as it would on the next run.
    fn drop_contested_repeats(&mut self) {
        if !self.is_contested() {
            return;
        }
        self.target = self.first_copies(&self.target, |_| true);
        self.take_a_shortened_target_as_applied();
        if !self.is_base(&self.target) {
            self.desired = self.first_copies(&self.desired, |_| true);
        }
    }

    /// Of a keyed array that [`is_contested`](Self::is_contested), keep only TARGET's
    /// first record under each key DESIRED does not hold.
    fn drop_contested_repeats_of_undeclared(&mut self, held: &Held) {
        if self.is_contested() {
            self.target = self.first_copies(&self.target, |identity| held.desired[identity] == 0);
        }
    }
}

/// Whether two inputs hold the same elements in the same order.
fn same_identities(a: &[Numbered], b: &[Numbered]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|((a, _), (b, _))| a == b)
}

/// DESIRED's array, each element TARGET holds too as TARGET spells it.
fn in_targets_spelling<L: Leaf>(
    target_held: &[Numbered],
    desired_held: &[Numbered],
    [target, desired]: [&[Node<L>]; 2],
) -> Vec<Node<L>> {
    let mut spelled: HashMap<usize, &Node<L>> = HashMap::new();
    for &(identity, t) in target_held {
        spelled.entry(identity).or_insert(&target[t]);
    }
    desired_held
        .iter()
        .map(|&(identity, d)| (*spelled.get(&identity).unwrap_or(&&desired[d])).clone())
        .collect()
}

/// What a run up to 0.1.1 made of `applied` when it was applied again: each array with
/// only the first of what it repeats, matched as `merge_keys` says for the one at `path`.
/// `None` where that is `applied` itself.
pub(super) fn without_repeats<L: Leaf>(
    applied: &Node<L>,
    merge_keys: &MergeKeys,
    path: &mut ManagedPath,
) -> Option<Node<L>> {
    match applied {
        Node::Leaf(_) => None,
        Node::Map(map) => {
            let mut cut: Vec<(&String, Node<L>)> = Vec::new();
            for (key, value) in map {
                path.push(key.clone());
                cut.extend(without_repeats(value, merge_keys, path).map(|value| (key, value)));
                path.pop();
            }
            if cut.is_empty() {
                return None;
            }
            let mut map = map.clone();
            map.extend(cut.into_iter().map(|(key, value)| (key.clone(), value)));
            Some(Node::Map(map))
        }
        Node::Array(elements) => {
            let keys = merge_keys.keyed_by(path, |keys| all_keyed(elements, keys));
            let mut seen = HashSet::new();
            let once: Vec<Cow<'_, Node<L>>> = elements
                .iter()
                .filter(|element| seen.insert(identity_of(element, keys)))
                .map(|element| {
                    let cut = keys.and_then(|_| record_without_repeats(element, merge_keys));
                    cut.map_or(Cow::Borrowed(element), Cow::Owned)
                })
                .collect();
            let is_same = once.len() == elements.len()
                && once
                    .iter()
                    .all(|element| matches!(element, Cow::Borrowed(_)));
            (!is_same).then(|| Node::Array(once.into_iter().map(Cow::into_owned).collect()))
        }
    }
}

/// [`without_repeats`] for a keyed record, where paths start again.
fn record_without_repeats<L: Leaf>(record: &Node<L>, merge_keys: &MergeKeys) -> Option<Node<L>> {
    without_repeats(record, merge_keys, &mut ManagedPath::new())
}

/// Whether `held` holds everything `wanted` does: each key's value at any depth, and
/// each element of an array.
fn holds<L: Leaf>(held: &Node<L>, wanted: &Node<L>) -> bool {
    match (held, wanted) {
        (Node::Map(held), Node::Map(wanted)) => wanted
            .iter()
            .all(|(key, wanted)| held.get(key).is_some_and(|held| holds(held, wanted))),
        (Node::Array(held), Node::Array(wanted)) => {
            let held: HashSet<&Node<L>> = held.iter().collect();
            wanted.iter().all(|element| held.contains(element))
        }
        _ => held == wanted,
    }
}

/// One element of the merge: its index in each input that holds it.
struct Element {
    identity: usize,
    target: Option<usize>,
    desired: Option<usize>,
    base: Option<usize>,
}

/// The elements of all three inputs, matched up, and each input's in its own order.
struct Elements {
    all: Vec<Element>,
    target: Vec<usize>,
    desired: Vec<usize>,
    base: Vec<usize>,
}

impl Elements {
    /// Match each input's elements with those of the same identity in the others, by how
    /// many of it come before them.
    fn new(inputs: &Identified) -> Elements {
        let mut all: Vec<Element> = Vec::new();
        let mut copies: Vec<Vec<usize>> = vec![Vec::new(); inputs.key.len()];
        let mut enter = |seq: &[Numbered], slot: fn(&mut Element) -> &mut Option<usize>| {
            let mut seen = vec![0; inputs.key.len()];
            seq.iter()
                .map(|&(identity, index)| {
                    let nth = seen[identity];
                    seen[identity] += 1;
                    if nth == copies[identity].len() {
                        copies[identity].push(all.len());
                        all.push(Element {
                            identity,
                            target: None,
                            desired: None,
                            base: None,
                        });
                    }
                    let element = copies[identity][nth];
                    *slot(&mut all[element]) = Some(index);
                    element
                })
                .collect()
        };
        let target = enter(&inputs.target, |element| &mut element.target);
        let desired = enter(&inputs.desired, |element| &mut element.desired);
        let base = enter(&inputs.base, |element| &mut element.base);
        Elements {
            all,
            target,
            desired,
            base,
        }
    }

    /// Three-way membership (order aside): the elements that TARGET or DESIRED holds
    /// and neither deleted since BASE, TARGET's first. With a prune, one DESIRED holds
    /// fewer times than BASE did is dropped from TARGET as well, though only while
    /// TARGET's is still one BASE held, which a record matched by its key need not
    /// be. One the user removed from TARGET stays removed, unless DESIRED now holds more of
    /// it than BASE did.
    fn survivors<L: Leaf>(
        &self,
        target: &[Node<L>],
        base: &[Node<L>],
        held: &Held,
        opts: &Options,
        keyed: bool,
    ) -> Vec<usize> {
        let base_values = LazyCell::new(|| -> HashSet<Cow<'_, Node<L>>> {
            let cut = (base.iter().filter(|_| keyed))
                .filter_map(|record| record_without_repeats(record, &opts.merge_keys));
            cut.map(Cow::Owned)
                .chain(base.iter().map(Cow::Borrowed))
                .collect()
        });
        let pruned = |element: &Element, t: usize| {
            element.desired.is_none()
                && held.desired[element.identity] < held.base[element.identity]
                && (!keyed
                    || element.base.is_some_and(|b| base[b] == target[t])
                    || base_values.contains(&target[t]))
        };
        let from_target = self.target.iter().filter(|&&e| {
            let element = &self.all[e];
            !(opts.prune && element.target.is_some_and(|t| pruned(element, t)))
        });
        let from_desired = self.desired.iter().filter(|&&e| {
            let element = &self.all[e];
            let more = held.desired[element.identity] > held.base[element.identity];
            element.target.is_none() && (element.base.is_none() || more)
        });
        from_target.chain(from_desired).copied().collect()
    }
}

/// How many times each input holds each identity.
struct Held {
    target: Vec<usize>,
    desired: Vec<usize>,
    base: Vec<usize>,
}

/// A warning for each element of an input that repeats it more often than the result
/// does (`held` and `kept`, by identity), unless the other side `removed` as many of
/// what `input` holds since BASE. Of a key DESIRED holds several records of, only copies
/// of one BASE held are ever dropped, which is a removal. The warning names the element
/// as this input spells it, which another input's equal copy may not. The path is empty,
/// relative to this array, as callers expect.
fn dropped_repeats<L: Leaf>(
    source: Source,
    input: &[Node<L>],
    numbered: &[Numbered],
    keys: Option<&[ManagedPath]>,
    held: &Held,
    kept: &[usize],
    removed: impl Fn(usize) -> usize,
) -> Vec<Warning<L>> {
    let by_value = |identity: usize| keys.is_some() && held.desired[identity] > 1;
    let held_here = match source {
        Source::Target => &held.target,
        Source::Desired => &held.desired,
    };
    let mut reported = vec![false; kept.len()];
    let mut warnings = Vec::new();
    for &(identity, index) in numbered {
        let (count, kept) = (held_here[identity], kept[identity]);
        if count < 2
            || by_value(identity)
            || count <= kept + removed(identity)
            || std::mem::replace(&mut reported[identity], true)
        {
            continue;
        }
        let (field, matched) =
            identity_of(&input[index], keys).expect("gated: every element of both sides is keyed");
        warnings.push(Warning {
            path: DiagnosticPath::new(),
            kind: WarningKind::DuplicateCollapsed {
                source,
                matched: matched.clone(),
                index,
                key: keys.map(|_| field.to_vec()),
                held: count,
                kept,
                declared_once: keys.is_some() && held.desired[identity] == 1,
            },
        });
    }
    warnings
}

/// Order the survivors move-aware, given the output value of each (`merged`) and, for
/// TARGET, DESIRED and BASE in turn, the survivors it holds in its own order. Returns
/// the array, its order and what a contradictory reorder placed against one side's
/// order, both as indexes into `merged`.
///
/// Each survivor is moved into the result, or copied there if it is borrowed from
/// an input, so the array is held once while it is assembled.
fn assemble<L: Leaf>(
    merged: Vec<Cow<'_, Node<L>>>,
    target: Vec<usize>,
    desired: Vec<usize>,
    base: Vec<usize>,
) -> (Vec<Node<L>>, Vec<usize>, Vec<usize>) {
    let (order, conflicts) = gts_order(merged.len(), &target, &desired, &base);
    let mut unplaced: Vec<Option<Cow<'_, Node<L>>>> = merged.into_iter().map(Some).collect();
    let out = order
        .iter()
        .map(|&i| {
            unplaced[i]
                .take()
                .expect("`order` places each survivor once")
                .into_owned()
        })
        .collect();
    (out, order, conflicts)
}

/// The order of the survivors, given the three inputs as vertex-index sequences
/// over `n` vertices (`target_seq`, `desired_seq`, `base_seq`). Deterministic, and
/// unchanged by a rerun whose TARGET is what this one wrote.
///
/// The inputs ask for `u` before `v` when a branch holds that order, unless BASE
/// held it too and the other branch reversed it. That is the edge rule of
/// Schwagerl, Uhrig and Westfechtel's generalized topological sort, with two
/// changes: it applies to every pair, where applied only to neighbours, as in the
/// paper, it loses order once both branches move something; and it drops a
/// branch's order only when the other branch reversed the pair, not when it merely
/// lacks one of the two.
///
/// That orders every pair TARGET holds, so those elements are ordered first, and
/// the ones only DESIRED holds are put among them where DESIRED has them. The result
/// keeps every order the inputs ask for whenever those orders admit one.
///
/// Returns `(order, conflict_ids)`:
/// - `order`: the `n` vertex indices in merged order (a permutation of `0..n`).
/// - `conflict_ids`: when the orders the inputs ask for form a cycle, the vertices
///   `order` places against one of them, in index order; otherwise empty.
fn gts_order(
    n: usize,
    target_seq: &[usize],
    desired_seq: &[usize],
    base_seq: &[usize],
) -> (Vec<usize>, Vec<usize>) {
    let inputs = Inputs::new(n, target_seq, desired_seq, base_seq);
    let held = inputs.order_target_held(target_seq, desired_seq);
    let order = inputs.place_desired_only(&held, desired_seq);
    let marked = inputs.misplaced(&order);
    let conflict_ids = (0..n).filter(|&v| marked[v]).collect();
    (order, conflict_ids)
}

/// Each vertex's position in each input, `None` where the input lacks it.
struct Inputs {
    target: Vec<Option<usize>>,
    desired: Vec<Option<usize>>,
    base: Vec<Option<usize>>,
}

impl Inputs {
    fn new(n: usize, target_seq: &[usize], desired_seq: &[usize], base_seq: &[usize]) -> Inputs {
        Inputs {
            target: places(n, target_seq),
            desired: places(n, desired_seq),
            base: places(n, base_seq),
        }
    }

    /// Whether `later`, which TARGET holds after `earlier`, still goes before it: only
    /// where DESIRED holds them that way round and BASE does not, so that it was
    /// DESIRED that moved them. Every other pair goes as TARGET has it, one BASE's
    /// order can't settle included.
    fn moved_ahead(&self, later: usize, earlier: usize) -> bool {
        match (
            self.in_desired_and_base(later),
            self.in_desired_and_base(earlier),
        ) {
            (Some((desired_later, base_later)), Some((desired_earlier, base_earlier))) => {
                desired_later < desired_earlier && base_earlier < base_later
            }
            _ => false,
        }
    }

    fn in_desired_and_base(&self, v: usize) -> Option<(usize, usize)> {
        Some((self.desired[v]?, self.base[v]?))
    }

    /// TARGET's vertices in TARGET's order, but for the pairs DESIRED moved
    /// ([`Inputs::moved_ahead`]). Where the orders of the pairs form a cycle, the
    /// vertices that reach each other through it keep TARGET's order, so a pair
    /// every input agrees on is never reversed, and the next run, which starts from
    /// this order, finds the same cycle and leaves it.
    ///
    /// Every pair goes one way or the other, so the merge sort leaves each vertex going
    /// before its neighbour even where there are cycles. The vertices of a
    /// cycle are then next to each other, in a group that ends where nothing after it
    /// goes before anything in it.
    fn order_target_held(&self, target_seq: &[usize], desired_seq: &[usize]) -> Vec<usize> {
        let mut order = merge_sort(target_seq.to_vec(), |later, earlier| {
            self.moved_ahead(later, earlier)
        });
        let first_led = self.first_led(&order, target_seq, desired_seq);
        let mut group_end = order.len();
        let mut reached = order.len();
        for start in (0..order.len()).rev() {
            reached = reached.min(first_led[start]);
            if reached >= start {
                order[start..group_end].sort_unstable_by_key(|&v| self.target[v]);
                group_end = start;
            }
        }
        order
    }

    /// For each place in `order`, the first place whose vertex the one there goes
    /// before, as a pair, `usize::MAX` for none.
    ///
    /// `a` goes before `b` when TARGET says so and DESIRED or BASE lacks one of them,
    /// or when two of these hold: TARGET says so, DESIRED says so, BASE says the
    /// opposite. A walk back through TARGET's order, then through DESIRED's, finds
    /// each of those with a prefix-minimum tree, so this is O(n log n).
    fn first_led(
        &self,
        order: &[usize],
        target_seq: &[usize],
        desired_seq: &[usize],
    ) -> Vec<usize> {
        let n = self.target.len();
        let place = places(n, order);
        let mut first_led = vec![usize::MAX; order.len()];

        let (mut any, mut lacking) = (usize::MAX, usize::MAX);
        let (mut by_desired, mut by_base) = (PrefixMin::new(n), PrefixMin::new(n));
        for &v in target_seq.iter().rev() {
            let at = place[v].expect("`order` holds what TARGET does");
            first_led[at] = match self.in_desired_and_base(v) {
                Some((desired, base)) => {
                    let from_desired_end = n - 1 - desired;
                    let led = lacking
                        .min(by_desired.min_before(from_desired_end))
                        .min(by_base.min_before(base));
                    by_desired.lower(from_desired_end, at);
                    by_base.lower(base, at);
                    led
                }
                None => {
                    lacking = lacking.min(at);
                    any
                }
            };
            any = any.min(at);
        }

        let mut by_base = PrefixMin::new(n);
        for &v in desired_seq.iter().rev() {
            if let (Some(at), Some(base)) = (place[v], self.base[v]) {
                first_led[at] = first_led[at].min(by_base.min_before(base));
                by_base.lower(base, at);
            }
        }
        first_led
    }

    /// `held`, the merged order of TARGET's vertices, with the ones only DESIRED
    /// holds put in: each before the first vertex DESIRED puts after it, or, where
    /// that is also before one DESIRED puts ahead of it, right after the last of
    /// those. Either way they keep DESIRED's order among themselves.
    fn place_desired_only(&self, held: &[usize], desired_seq: &[usize]) -> Vec<usize> {
        let place = places(self.target.len(), held);
        let mut first_following = vec![held.len(); desired_seq.len()];
        let mut following = held.len();
        for (i, &v) in desired_seq.iter().enumerate().rev() {
            following = place[v].map_or(following, |at| at.min(following));
            first_following[i] = following;
        }

        let mut out = Vec::with_capacity(self.target.len());
        let (mut taken, mut after_preceding) = (0, 0);
        for (&v, &following) in desired_seq.iter().zip(&first_following) {
            if let Some(at) = place[v] {
                after_preceding = after_preceding.max(at + 1);
                continue;
            }
            let slot = following.max(after_preceding);
            out.extend_from_slice(&held[taken..slot]);
            taken = slot;
            out.push(v);
        }
        out.extend_from_slice(&held[taken..]);
        out
    }

    /// Mark both vertices of each pair `order` places against an order the inputs
    /// ask for.
    ///
    /// For `u` placed before `v`, a branch asks for `v` first when it holds `v`
    /// first and either `u` or `v` is missing from BASE or the other branch, or
    /// BASE holds `u` first, or the other branch holds `u` later. Each of those is
    /// a pair of comparisons between `u` and `v`, which one sweep over `order`
    /// finds with a prefix-minimum tree, so the check is O(n log n).
    fn misplaced(&self, order: &[usize]) -> Vec<bool> {
        let mut marked = vec![false; self.target.len()];
        let base = &self.base;
        for (pos, other) in [(&self.target, &self.desired), (&self.desired, &self.target)] {
            let size = pos.iter().flatten().max().map_or(0, |&p| p + 1);
            let lacks = |v: usize| base[v].is_none() || other[v].is_none();
            let flagged = |v: usize, flag: bool| pos[v].filter(|_| flag).map(|x| (x, 1));
            let any = |v: usize| pos[v].map(|x| (x, 0));
            let base_first = |v: usize| Some((pos[v]?, !base[v]?));
            let other_later = |v: usize| Some((pos[v]?, other[v]?));
            let cases: [(Coordinates, Coordinates); 4] = [
                (&|u| flagged(u, lacks(u)), &any),
                (&|u| flagged(u, true), &|v| any(v).filter(|_| lacks(v))),
                (&base_first, &base_first),
                (&other_later, &other_later),
            ];
            for (earlier, later) in cases {
                mark_inversions(order, size, earlier, later, &mut marked);
            }
        }
        marked
    }
}

/// Each of `n` vertices' index in `seq`, `None` where it lacks the vertex.
fn places(n: usize, seq: &[usize]) -> Vec<Option<usize>> {
    let mut places = vec![None; n];
    for (i, &v) in seq.iter().enumerate() {
        places[v] = Some(i);
    }
    places
}

/// A vertex's point in one of [`Inputs::misplaced`]'s comparisons, if it has one.
type Coordinates<'a> = &'a dyn Fn(usize) -> Option<(usize, usize)>;

/// Mark each vertex `v` of `order` that some `u` before it beats, and each such `u`:
/// `earlier(u)` is above `later(v)` in both coordinates, the first of which is below
/// `size`.
fn mark_inversions(
    order: &[usize],
    size: usize,
    earlier: Coordinates,
    later: Coordinates,
    marked: &mut [bool],
) {
    let flipped = |(x, y): (usize, usize)| (size - 1 - x, !y);
    sweep(
        order.iter().copied(),
        size,
        |u| earlier(u).map(flipped),
        |v| later(v).map(flipped),
        marked,
    );
    sweep(order.iter().rev().copied(), size, later, earlier, marked);
}

/// Walk `vertices`, marking each whose `query` point has an `insert` point of an
/// earlier vertex below it in both coordinates.
fn sweep(
    vertices: impl Iterator<Item = usize>,
    size: usize,
    insert: impl Fn(usize) -> Option<(usize, usize)>,
    query: impl Fn(usize) -> Option<(usize, usize)>,
    marked: &mut [bool],
) {
    let mut lowest = PrefixMin::new(size);
    for v in vertices {
        if let Some((index, value)) = query(v) {
            if lowest.min_before(index) < value {
                marked[v] = true;
            }
        }
        if let Some((index, value)) = insert(v) {
            lowest.lower(index, value);
        }
    }
}

/// A Fenwick tree over `0..len` answering the minimum value below an index.
struct PrefixMin(Vec<usize>);

impl PrefixMin {
    fn new(len: usize) -> PrefixMin {
        PrefixMin(vec![usize::MAX; len + 1])
    }

    fn lower(&mut self, index: usize, value: usize) {
        let mut node = index + 1;
        while node < self.0.len() {
            self.0[node] = self.0[node].min(value);
            node += node & node.wrapping_neg();
        }
    }

    fn min_before(&self, end: usize) -> usize {
        let mut best = usize::MAX;
        let mut node = end;
        while node > 0 {
            best = best.min(self.0[node]);
            node &= node - 1;
        }
        best
    }
}

/// A stable merge sort that keeps `items` in order but for the pairs where
/// `moved_ahead(later, earlier)`. Unlike the standard sorts it never panics where those
/// run in a cycle, and each item of its result still goes before the next.
fn merge_sort(mut items: Vec<usize>, moved_ahead: impl Fn(usize, usize) -> bool) -> Vec<usize> {
    let len = items.len();
    let mut merged = items.clone();
    let mut width = 1;
    while width < len {
        for start in (0..len).step_by(2 * width) {
            let middle = (start + width).min(len);
            let end = (start + 2 * width).min(len);
            let (mut left, mut right) = (start, middle);
            for slot in &mut merged[start..end] {
                let take_right =
                    right < end && (left == middle || moved_ahead(items[right], items[left]));
                if take_right {
                    *slot = items[right];
                    right += 1;
                } else {
                    *slot = items[left];
                    left += 1;
                }
            }
        }
        std::mem::swap(&mut items, &mut merged);
        width *= 2;
    }
    items
}

/// A record's identity for keyed matching: the first `keys` field it carries, as a
/// path from the record, and that field's value, borrowed from the record (the field
/// disambiguates `name:"x"` from `id:"x"`).
pub(super) type Ident<'a, L> = (&'a [String], &'a Node<L>);

/// The [`Ident`] of `e`, or `None` if `e` isn't an object with a candidate field. A
/// nested field is reached through objects only, so an element lacking a step of it,
/// or holding anything else there, a list included, does not carry it.
/// The engine's matching and the collapse check's both go through it, so the two
/// agree on what a key is.
pub(super) fn key_of<'a, L: Leaf>(e: &'a Node<L>, keys: &'a [ManagedPath]) -> Option<Ident<'a, L>> {
    keys.iter()
        .find_map(|field| Some((&field[..], e.get_path(field)?)))
}

/// What the merge matches `element` by: the [`Ident`] of a keyed record, which not
/// every BASE element has, or, without `keys`, its whole value, under no field.
fn identity_of<'a, L: Leaf>(
    element: &'a Node<L>,
    keys: Option<&'a [ManagedPath]>,
) -> Option<Ident<'a, L>> {
    match keys {
        Some(keys) => key_of(element, keys),
        None => Some((&[], element)),
    }
}

/// Whether every element of `seq` is an object carrying a candidate key field.
fn all_keyed<L: Leaf>(seq: &[Node<L>], keys: &[ManagedPath]) -> bool {
    seq.iter().all(|e| key_of(e, keys).is_some())
}

#[cfg(test)]
mod tests {
    use super::{gts_order, ordered_merge};
    use crate::reconcile::Options;
    use crate::value::{Leaf, Node};
    use std::cell::Cell;
    use std::hash::{Hash, Hasher};

    thread_local! {
        static LEAVES_HASHED: Cell<usize> = const { Cell::new(0) };
    }

    /// A leaf that counts how often it is hashed, on this thread.
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Counted(usize);

    impl Hash for Counted {
        fn hash<H: Hasher>(&self, state: &mut H) {
            LEAVES_HASHED.with(|hashed| hashed.set(hashed.get() + 1));
            self.0.hash(state);
        }
    }

    impl std::fmt::Display for Counted {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.0)
        }
    }

    impl Leaf for Counted {}

    /// Hashing an element is the costly part of a long array's merge, so a value
    /// merge hashes each element of each input exactly once, however the inputs
    /// disagree: here DESIRED reverses TARGET, and TARGET repeats an element that
    /// BASE held and DESIRED dropped, so it is pruned.
    #[test]
    fn a_value_merge_hashes_each_element_once() {
        let n = 1000;
        let leaves = |values: Vec<usize>| -> Vec<Node<Counted>> {
            values.into_iter().map(|v| Node::Leaf(Counted(v))).collect()
        };
        let target = leaves((0..n).chain([0]).collect());
        let desired = leaves((1..n).rev().collect());
        let base = leaves((0..n).collect());
        LEAVES_HASHED.with(|hashed| hashed.set(0));

        let (merged, warnings, _) =
            ordered_merge(&target, &desired, &base, &Options::default(), None);

        let hashed = LEAVES_HASHED.with(Cell::get);
        assert_eq!(hashed, target.len() + desired.len() + base.len());
        assert_eq!(merged, leaves((1..n).rev().collect()));
        let rendered: Vec<String> = warnings.iter().map(|w| w.render(".")).collect();
        assert_eq!(rendered.len(), 1, "only the repeat: {rendered:?}");
    }

    /// A small deterministic generator, so the comparison needs no dependency and
    /// fails the same way every run.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, bound: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) % bound as u64) as usize
        }
    }

    /// A random sequence of distinct vertices below `n`, of random length.
    fn random_sequence(rng: &mut Lcg, n: usize) -> Vec<usize> {
        let mut vertices: Vec<usize> = (0..n).filter(|_| rng.below(4) != 0).collect();
        for i in (1..vertices.len()).rev() {
            vertices.swap(i, rng.below(i + 1));
        }
        vertices
    }

    /// Whether the inputs, given as each vertex's position in them, ask for `u` to
    /// go before `v`: a branch's order of the pair, unless BASE had the pair that
    /// way too and the other branch reversed it.
    fn asked_before(
        [target_pos, desired_pos, base_pos]: [&[Option<usize>]; 3],
        u: usize,
        v: usize,
    ) -> bool {
        let before = |pos: &[Option<usize>], a: usize, b: usize| matches!((pos[a], pos[b]), (Some(x), Some(y)) if x < y);
        let kept = |pos: &[Option<usize>], other: &[Option<usize>]| {
            before(pos, u, v) && !(before(base_pos, u, v) && before(other, v, u))
        };
        kept(target_pos, desired_pos) || kept(desired_pos, target_pos)
    }

    #[test]
    fn every_order_the_inputs_ask_for_holds_unless_they_conflict() {
        let mut rng = Lcg(97);
        let (mut compared, mut conflicts) = (0, 0);
        while compared < 20_000 {
            let n = 1 + rng.below(5);
            let target = random_sequence(&mut rng, n);
            let desired = random_sequence(&mut rng, n);
            let base = random_sequence(&mut rng, n);
            if !(0..n).all(|v| target.contains(&v) || desired.contains(&v)) {
                continue;
            }
            let case = format!("target {target:?}, desired {desired:?}, base {base:?}");
            let positions = |seq: &[usize]| {
                let mut pos = vec![None; n];
                for (i, &v) in seq.iter().enumerate() {
                    pos[v] = Some(i);
                }
                pos
            };
            let inputs = [
                &positions(&target)[..],
                &positions(&desired),
                &positions(&base),
            ];
            let mut reaches = vec![vec![false; n]; n];
            for (u, row) in reaches.iter_mut().enumerate() {
                for (v, reached) in row.iter_mut().enumerate() {
                    *reached = asked_before(inputs, u, v);
                }
            }
            for k in 0..n {
                for u in 0..n {
                    for v in 0..n {
                        reaches[u][v] |= reaches[u][k] && reaches[k][v];
                    }
                }
            }
            let cyclic = (0..n).any(|v| reaches[v][v]);

            let (order, conflict) = gts_order(n, &target, &desired, &base);
            let mut sorted = order.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, (0..n).collect::<Vec<_>>(), "{case}");
            let placed = positions(&order);
            let mut misplaced: Vec<usize> = (0..n)
                .filter(|&u| {
                    (0..n).any(|v| {
                        (asked_before(inputs, u, v) && placed[v] < placed[u])
                            || (asked_before(inputs, v, u) && placed[u] < placed[v])
                    })
                })
                .collect();
            misplaced.sort_unstable();
            assert!(
                !conflict.is_empty() || misplaced.is_empty(),
                "{case}: {order:?} goes against {misplaced:?} with no conflict reported"
            );
            assert_eq!(conflict.is_empty(), !cyclic, "{case}: {order:?}");
            assert_eq!(conflict, misplaced, "{case}: {order:?}");
            assert_eq!(
                gts_order(n, &order, &desired, &desired),
                (order.clone(), Vec::new()),
                "{case}: a rerun moved something"
            );
            compared += 1;
            conflicts += usize::from(cyclic);
        }
        assert_eq!(conflicts, 4446);
    }

    /// Every sequence of distinct vertices below `n`, of every length.
    fn sequences(n: usize) -> Vec<Vec<usize>> {
        let mut all = vec![Vec::new()];
        let mut grown = 0;
        while grown < all.len() {
            let shorter = all[grown].clone();
            for v in (0..n).filter(|v| !shorter.contains(v)) {
                all.push(shorter.iter().copied().chain([v]).collect());
            }
            grown += 1;
        }
        all
    }

    // Over every three inputs of up to four elements, which TARGET holds in the order
    // of their numbers, since only the numbering differs otherwise. A pair only DESIRED
    // holds may have to give way: TARGET puts `a` before `b` for its `x` between them,
    // and DESIRED puts `b` before `a` for its `y`.
    #[test]
    fn an_order_no_input_disputes_holds_and_a_rerun_moves_nothing() {
        let n = 4;
        let sequences = sequences(n);
        let mut compared = 0;
        for target in (0..=n).map(|len| (0..len).collect::<Vec<usize>>()) {
            let target = &target;
            for desired in &sequences {
                if !(0..n).all(|v| target.contains(&v) || desired.contains(&v)) {
                    continue;
                }
                for base in &sequences {
                    let case = || format!("target {target:?}, desired {desired:?}, base {base:?}");
                    let (order, _) = gts_order(n, target, desired, base);
                    let before = |seq: &[usize], u: usize, v: usize| {
                        let at = |x| seq.iter().position(|&y| y == x);
                        Some(at(u)? < at(v)?)
                    };
                    for (u, v) in (0..n).flat_map(|u| (0..n).map(move |v| (u, v))) {
                        let undisputed = before(target, u, v) == Some(true)
                            && before(desired, u, v) != Some(false)
                            && before(base, u, v) != Some(false);
                        assert!(
                            !undisputed || before(&order, u, v) == Some(true),
                            "{}: {order:?} reverses {u} and {v}",
                            case()
                        );
                    }
                    for next_base in [base, desired] {
                        let (again, _) = gts_order(n, &order, desired, next_base);
                        assert_eq!(again, order, "{}: a rerun moved something", case());
                    }
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, 13_390);
    }

    // DESIRED moved `a` last and TARGET moved it first, with `b` before `c` in every
    // input, so the three form a cycle and TARGET's order of them stands.
    #[test]
    fn a_cycle_keeps_targets_order_of_its_elements() {
        assert_eq!(
            order("b a c", "a b c", "b c a"),
            ("a b c".to_string(), "a c".to_string())
        );
    }

    // BASE holds the odd elements before the even ones, TARGET holds everything
    // ascending, and DESIRED reverses everything after `0`. Every pair is ordered
    // by one side's change or by agreement, and the evens all go first, so a
    // million vertices sort and are checked as a whole.
    #[test]
    fn ordering_a_long_reorder_on_both_sides_scales() {
        let pairs = 500_000;
        let target: Vec<usize> = (0..=2 * pairs).collect();
        let desired: Vec<usize> = [0]
            .into_iter()
            .chain((1..=pairs).rev().flat_map(|i| [2 * i, 2 * i - 1]))
            .collect();
        let base: Vec<usize> = (1..=pairs)
            .map(|i| 2 * i - 1)
            .chain((1..=pairs).map(|i| 2 * i))
            .collect();
        let (order, conflict) = crate::test_support::within_a_minute(move || {
            gts_order(target.len(), &target, &desired, &base)
        });
        let expected: Vec<usize> = [0]
            .into_iter()
            .chain((1..=pairs).rev().map(|i| 2 * i))
            .chain((1..=pairs).rev().map(|i| 2 * i - 1))
            .collect();
        assert_eq!(order, expected);
        assert!(conflict.is_empty());
    }

    /// Run `gts_order` over space-separated element names and render its result
    /// the same way, as `(order, conflict)`. A name's vertex index is its position
    /// in TARGET (then any DESIRED-only name), which is how `assemble` numbers
    /// survivors.
    fn order(base: &str, target: &str, desired: &str) -> (String, String) {
        let mut names: Vec<&str> = Vec::new();
        for name in target.split_whitespace().chain(desired.split_whitespace()) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let seq = |s: &str| -> Vec<usize> {
            s.split_whitespace()
                .map(|name| {
                    names
                        .iter()
                        .position(|n| *n == name)
                        .expect("every name appears in target or desired")
                })
                .collect()
        };
        let render = |vertices: &[usize]| {
            vertices
                .iter()
                .map(|&v| names[v])
                .collect::<Vec<_>>()
                .join(" ")
        };
        let (out, conflict) = gts_order(names.len(), &seq(target), &seq(desired), &seq(base));
        (render(&out), render(&conflict))
    }

    // TARGET and DESIRED each moved a different element: DESIRED took `x` from
    // between `z` and `y` to the end, TARGET took `z` from the front to the end.
    // Each pair keeps the order of the branch that changed it, which is one order.
    #[test]
    fn a_move_on_each_side_both_land() {
        assert_eq!(
            order("z x y", "x y z", "y z x"),
            ("y x z".to_string(), String::new())
        );
    }

    // Every input holds `a` before `d`, so the result does too, and `e`, which
    // DESIRED put first, stays ahead of everything both branches hold.
    #[test]
    fn an_order_all_three_inputs_hold_is_kept() {
        assert_eq!(
            order("a b c d", "b a c d", "e a b d f c"),
            ("e b a d f c".to_string(), String::new())
        );
    }

    // An element only TARGET holds stays ahead of the elements TARGET puts after
    // it, wherever DESIRED moved them.
    #[test]
    fn a_one_sided_element_keeps_its_place_around_a_move() {
        assert_eq!(
            order("a b c", "x a b c", "a c b"),
            ("x a c b".to_string(), String::new())
        );
    }

    // `a` before `c` (all agree), `c` before `d` (TARGET moved it) and `d` before
    // `a` (DESIRED moved it) cannot all hold. One of them gives way and only its
    // pair is named, while DESIRED's move of `b` to the end still lands.
    #[test]
    fn a_cycle_among_shared_elements_names_only_the_pair_it_breaks() {
        assert_eq!(
            order("a b d e c", "a b c d e", "d a e c b"),
            ("a c d e b".to_string(), "a d".to_string())
        );
    }

    // Both branches added `n`, in different places and with no BASE to say which
    // moved it, so its order against `a`, `b` and `c` is a conflict, settled in
    // TARGET's favour. DESIRED's swap of `h` and `i` is not part of it and lands.
    #[test]
    fn a_conflict_leaves_an_unrelated_move_to_land() {
        assert_eq!(
            order("a b c d e f h i", "n a b c d e f h i", "a b c n d e f i h"),
            ("n a b c d e f i h".to_string(), "n a b c".to_string())
        );
    }

    // `d` and `f` are only in TARGET, which puts `d` first; that order holds even
    // inside the conflict DESIRED's move of `b` ahead of `a` causes.
    #[test]
    fn one_sided_elements_keep_their_own_order_inside_a_conflict() {
        assert_eq!(
            order("a c b e", "a d f b e c", "b a c e"),
            ("a d f b e c".to_string(), "a b".to_string())
        );
    }

    // TARGET put `x` between `a` and `b`, which DESIRED swapped, so `x` has no
    // place both branches accept. The cycle is broken in TARGET's order, which
    // leaves the swap out and names its pair.
    #[test]
    fn an_element_anchored_between_a_swapped_pair_conflicts() {
        assert_eq!(
            order("a b", "a x b", "b a"),
            ("a x b".to_string(), "a b".to_string())
        );
    }
}
