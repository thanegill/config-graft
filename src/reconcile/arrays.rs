//! The array merge of the reconcile engine.
//!
//! `deep_merge` delegates every array-vs-array case here, which reconciles element
//! membership three-way against BASE and orders the survivors move-aware. It
//! matches elements by whole value by default, or -- when a key field is configured
//! and every element of both sides is an object carrying it -- by that key,
//! deep-merging the matched records.

use super::{reconcile, ManagedPath, Options};
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Source, Step, Warning, WarningKind};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::hash::Hash;

/// Merge a TARGET array with a DESIRED array three-way against `base`, returning
/// the new element list and any [`Warning`]s (each with a path *relative to* this
/// array -- empty for a contradictory reorder of the array itself, a
/// `[field=value]` element selector for a conflict nested inside a keyed record).
/// BASE elements only matter when BASE is itself an array here; anything else
/// (absent / type change) leaves membership a plain two-way union. `path` is this
/// array's full object-key path from the reconcile root -- used to resolve per-path
/// merge keys.
pub(super) fn combine<L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    base: Option<&Node<L>>,
    opts: &Options,
    path: &ManagedPath,
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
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
/// when [`merge_key_fields`] found `keys`, by the first of them each element
/// carries (a keyed record). Matched keyed records are three-way *merged* (fields
/// reconciled); value-matched elements are taken as-is. Returns the ordered
/// survivors and any [`Warning`]s (a contradictory reorder at this array,
/// plus, in keyed mode, conflicts nested inside a merged record).
fn ordered_merge<L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    base: &[Node<L>],
    opts: &Options,
    keys: Option<&[ManagedPath]>,
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
    match keys {
        Some(keys) => keyed_merge(target, desired, base, opts, keys),
        None => value_merge(target, desired, base, opts.prune),
    }
}

/// Value-identity merge: survivors are the membership set (by value); each is
/// emitted as-is. Elements are whole values (no recursion), so the only possible
/// conflict is a contradictory reorder of the array itself.
fn value_merge<L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    base: &[Node<L>],
    prune: bool,
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
    let values = Interned::new(target, desired, base);
    let survivors = membership_merge(&values, prune);
    let mut survivor_index = vec![None; values.distinct.len()];
    for (index, &value) in survivors.iter().enumerate() {
        survivor_index[value] = Some(index);
    }
    let position = |&value: &usize| survivor_index[value];
    let merged = survivors
        .iter()
        .map(|&value| Cow::Borrowed(values.distinct[value]))
        .collect();
    let (out, mut warnings) = assemble(
        merged,
        values.target.iter().map(position),
        values.desired.iter().map(position),
        values.base.iter().map(position),
    );
    warnings.extend(value_duplicates(
        target,
        &values.target,
        &survivor_index,
        Source::Target,
    ));
    warnings.extend(value_duplicates(
        desired,
        &values.desired,
        &survivor_index,
        Source::Desired,
    ));
    (out, warnings)
}

/// The three inputs of a value merge with each element replaced by the index of
/// its value among the distinct values they hold, numbered in the order TARGET,
/// DESIRED, then BASE first holds each. `distinct` keeps that first copy, so where
/// two inputs spell one value differently (`1.0` and `1`) it is TARGET's, then
/// DESIRED's, then BASE's. Hashing an element is what a long array spends its
/// time on (a JSON number hashes by the value its literal denotes), so each
/// element is hashed here once and the merge works on the indexes.
struct Interned<'a, L: Leaf> {
    distinct: Vec<&'a Node<L>>,
    target: Vec<usize>,
    desired: Vec<usize>,
    base: Vec<usize>,
}

impl<'a, L: Leaf> Interned<'a, L> {
    fn new(target: &'a [Node<L>], desired: &'a [Node<L>], base: &'a [Node<L>]) -> Self {
        // An upper bound on the distinct values, so the map never grows: growing
        // hashes every entry again.
        let mut index_of: HashMap<&'a Node<L>, usize> =
            HashMap::with_capacity(target.len() + desired.len() + base.len());
        let mut distinct = Vec::new();
        let mut intern = |seq: &'a [Node<L>]| -> Vec<usize> {
            seq.iter()
                .map(|element| {
                    *index_of.entry(element).or_insert_with(|| {
                        distinct.push(element);
                        distinct.len() - 1
                    })
                })
                .collect()
        };
        let (target, desired, base) = (intern(target), intern(desired), intern(base));
        Interned {
            distinct,
            target,
            desired,
            base,
        }
    }
}

/// Key-identity merge: elements are matched by the first present `keys` field.
/// Survivors are the membership set of *keys*, except that a record DESIRED dropped
/// is pruned only while TARGET's still equals BASE's, as one value; each survivor's
/// value is the three-way merge of the matched objects (or the lone side's object
/// when present on only one branch). A conflict *inside* a merged record is surfaced
/// too, with a `[field=value]` element selector prepended to its path so it locates
/// down to the record (e.g. `[name="web"].tags`).
fn keyed_merge<'a, L: Leaf>(
    target: &'a [Node<L>],
    desired: &'a [Node<L>],
    base: &'a [Node<L>],
    opts: &Options,
    keys: &'a [ManagedPath],
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
    let key = |e: &'a Node<L>| key_of(e, keys);
    let mut by_key: HashMap<Ident<'a, L>, KeyedRecords<'a, L>> = HashMap::new();
    for e in target {
        let k = key(e).expect("gated: every target element is keyed");
        by_key.entry(k).or_default().target.get_or_insert(e);
    }
    for e in desired {
        let k = key(e).expect("gated: every desired element is keyed");
        by_key.entry(k).or_default().desired.get_or_insert(e);
    }
    for e in base {
        if let Some(records) = key(e).and_then(|k| by_key.get_mut(&k)) {
            records.base.get_or_insert(e);
        }
    }

    // Survivor keys, in membership order: the `membership_merge` rule on keys,
    // except that a dropped record the app edited survives.
    let mut survivors: Vec<Ident<'a, L>> = Vec::new();
    let mut survive = |k: Ident<'a, L>, records: &mut KeyedRecords<'a, L>| {
        if records.survivor_index.is_none() {
            records.survivor_index = Some(survivors.len());
            survivors.push(k);
        }
    };
    for e in target {
        let k = key(e).expect("gated: every target element is keyed");
        let records = by_key.get_mut(&k).expect("every target key was noted");
        let pruned = opts.prune && records.desired.is_none() && records.base == records.target;
        if !pruned {
            survive(k, records);
        }
    }
    for e in desired {
        let k = key(e).expect("gated: every desired element is keyed");
        let records = by_key.get_mut(&k).expect("every desired key was noted");
        let removed_from_target = records.base.is_some() && records.target.is_none();
        if !removed_from_target {
            survive(k, records);
        }
    }

    // Merged value per survivor key. When a survivor is present on both sides its
    // fields are reconciled recursively; any conflict from that merge is kept,
    // tagged with the record's `[field=value]` selector so it locates inside the
    // array.
    let mut merged: Vec<Cow<'a, Node<L>>> = Vec::with_capacity(survivors.len());
    let mut nested: Vec<Warning<L>> = Vec::new();
    for k in &survivors {
        let records = &by_key[k];
        let value = match (records.target, records.desired) {
            (Some(t), Some(d)) => {
                let (m, conflicts) = reconcile(t, d, records.base, opts);
                let (field, key_value) = k;
                let selector = Step::Selector {
                    field: field.to_vec(),
                    value: key_value.to_string(),
                };
                for mut c in conflicts {
                    c.path.prepend(selector.clone());
                    nested.push(c);
                }
                Cow::Owned(m)
            }
            (Some(t), None) => Cow::Borrowed(t),
            (None, Some(d)) => Cow::Borrowed(d),
            (None, None) => unreachable!("a survivor key comes from target or desired"),
        };
        merged.push(value);
    }

    let position = |e: &Node<L>| key_of(e, keys).and_then(|k| by_key.get(&k)?.survivor_index);
    let (out, mut conflicts) = assemble(
        merged,
        target.iter().map(position),
        desired.iter().map(position),
        base.iter().map(position),
    );
    conflicts.append(&mut nested);
    conflicts.extend(key_duplicates(target, keys, &out, Source::Target));
    conflicts.extend(key_duplicates(desired, keys, &out, Source::Desired));
    (out, conflicts)
}

/// Where one merge key turns up: its first record in each input, which is the one
/// a match uses, and its index among the survivors if it survives. Only keys TARGET
/// or DESIRED holds get an entry; survival and the merge consult BASE for no other.
struct KeyedRecords<'a, L: Leaf> {
    target: Option<&'a Node<L>>,
    desired: Option<&'a Node<L>>,
    base: Option<&'a Node<L>>,
    survivor_index: Option<usize>,
}

impl<L: Leaf> Default for KeyedRecords<'_, L> {
    fn default() -> Self {
        Self {
            target: None,
            desired: None,
            base: None,
            survivor_index: None,
        }
    }
}

/// Warn for each value `input` holds more than once, saying how many survived.
/// `values` is `input` as interned, element for element. Membership is a set, so
/// one copy survives at most, and none where the value was pruned. The warning
/// names the value as this input spells it, which another input's equal copy may
/// not. Nothing is cloned unless there is something to report. The path is empty,
/// relative to this array, as callers expect.
fn value_duplicates<L: Leaf>(
    input: &[Node<L>],
    values: &[usize],
    survivor_index: &[Option<usize>],
    source: Source,
) -> Vec<Warning<L>> {
    let mut held = vec![0usize; survivor_index.len()];
    let mut repeats = false;
    for &value in values {
        held[value] += 1;
        repeats |= held[value] == 2;
    }
    if !repeats {
        return Vec::new();
    }
    let mut reported = vec![false; survivor_index.len()];
    let mut warnings = Vec::new();
    for (element, &value) in input.iter().zip(values) {
        if held[value] < 2 || std::mem::replace(&mut reported[value], true) {
            continue;
        }
        warnings.push(Warning {
            path: DiagnosticPath::new(),
            kind: WarningKind::DuplicateCollapsed {
                source,
                matched: element.clone(),
                key: None,
                held: held[value],
                kept: usize::from(survivor_index[value].is_some()),
            },
        });
    }
    warnings
}

/// The same for key identity: two records sharing a merge key collapse to one, so
/// the loser's fields go entirely. Reported with the `[field=value]` selector that
/// names the record elsewhere.
fn key_duplicates<L: Leaf>(
    seq: &[Node<L>],
    keys: &[ManagedPath],
    out: &[Node<L>],
    source: Source,
) -> Vec<Warning<L>> {
    let idents: Vec<Ident<'_, L>> = seq.iter().filter_map(|e| key_of(e, keys)).collect();
    let held = tally(&idents);
    let mut kept_counts = None;
    let mut reported: HashSet<&Ident<'_, L>> = HashSet::new();
    let mut warnings = Vec::new();
    for ident in &idents {
        if held[ident] < 2 || !reported.insert(ident) {
            continue;
        }
        let (field, value) = ident;
        warnings.push(Warning {
            path: DiagnosticPath::new(),
            kind: WarningKind::DuplicateCollapsed {
                source,
                matched: (*value).clone(),
                key: Some(field.to_vec()),
                held: held[ident],
                kept: kept_counts
                    .get_or_insert_with(|| tally(out.iter().filter_map(|e| key_of(e, keys))))
                    .get(ident)
                    .copied()
                    .unwrap_or(0),
            },
        });
    }
    warnings
}

/// How many times each item occurs.
fn tally<T: Hash + Eq>(items: impl IntoIterator<Item = T>) -> HashMap<T, usize> {
    let mut counts = HashMap::new();
    for item in items {
        *counts.entry(item).or_default() += 1;
    }
    counts
}

/// Shared GTS assembly: given the output value per survivor (`merged`) and, for
/// each element of TARGET, DESIRED and BASE in turn, its survivor index, order the
/// survivors move-aware and report any contradictory reorder as a single warning at
/// this array (empty path -- callers prepend the array's own key).
///
/// Each survivor is moved into the result, or copied there if it is borrowed from
/// an input, so the array is held once while it is assembled.
fn assemble<L: Leaf>(
    merged: Vec<Cow<'_, Node<L>>>,
    target: impl IntoIterator<Item = Option<usize>>,
    desired: impl IntoIterator<Item = Option<usize>>,
    base: impl IntoIterator<Item = Option<usize>>,
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
    let n = merged.len();
    if n <= 1 {
        return (
            merged.into_iter().map(Cow::into_owned).collect(),
            Vec::new(),
        );
    }
    // Restrict each input to the survivors, in its own order (deduped), as an
    // index sequence.
    fn restrict(n: usize, seq: impl IntoIterator<Item = Option<usize>>) -> Vec<usize> {
        let mut seen = vec![false; n];
        seq.into_iter()
            .flatten()
            .filter(|&i| !std::mem::replace(&mut seen[i], true))
            .collect()
    }
    let (order, conflict_ids) = gts_order(
        n,
        &restrict(n, target),
        &restrict(n, desired),
        &restrict(n, base),
    );
    let conflicts = if conflict_ids.is_empty() {
        Vec::new()
    } else {
        vec![Warning {
            path: DiagnosticPath::new(),
            kind: WarningKind::ContradictoryReorder {
                elements: conflict_ids
                    .iter()
                    .map(|&i| Node::clone(&merged[i]))
                    .collect(),
            },
        }]
    };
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
    (out, conflicts)
}

/// The order of the survivors, given the three inputs as vertex-index sequences
/// over `n` vertices (`target_seq`, `desired_seq`, `base_seq`). Deterministic and
/// idempotent; ties break by [`tie_break_key`].
///
/// The inputs ask for `u` before `v` when a branch holds that order, unless BASE
/// held it too and the other branch reversed it. That is the edge rule of
/// Schwagerl, Uhrig and Westfechtel's generalized topological sort, with two
/// changes: it applies to every pair, where applied only to neighbours, as in the
/// paper, it loses order once both branches move something; and it drops a
/// branch's order only when the other branch reversed the pair, not when it merely
/// lacks one of the two. It orders every pair both branches hold, so those elements
/// sort into the one order the rule allows, if it allows one. An element only one
/// branch holds then goes after the last of them that branch puts before it, and
/// before the first it puts after. The result keeps every order the inputs ask for
/// whenever those orders admit one.
///
/// Returns `(order, conflict_ids)`:
/// - `order`: the `n` vertex indices in merged order (a permutation of `0..n`).
/// - `conflict_ids`: when the orders the inputs ask for form a cycle, the vertices
///   `order` places against one of them, in index order; otherwise empty. The sort
///   starts from TARGET's order and compares a pair the branches order differently,
///   with no BASE to tell which moved, TARGET's way, which settles it unless the
///   rest of a cycle forces otherwise. A move elsewhere in the array still lands.
fn gts_order(
    n: usize,
    target_seq: &[usize],
    desired_seq: &[usize],
    base_seq: &[usize],
) -> (Vec<usize>, Vec<usize>) {
    let inputs = Inputs::new(n, target_seq, desired_seq, base_seq);
    let in_both: Vec<usize> = target_seq
        .iter()
        .copied()
        .filter(|&v| inputs.desired[v].is_some())
        .collect();
    let shared = merge_sort(in_both, |a, b| inputs.shared_before(a, b));
    let unordered = inputs.misplaced(&shared, n, false).contains(&true);
    let mut rank = vec![None; n];
    for (r, &v) in shared.iter().enumerate() {
        rank[v] = Some(r);
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for w in shared.windows(2) {
        adj[w[0]].push(w[1]);
    }
    anchor_one_sided(target_seq, &shared, &rank, &mut adj);
    anchor_one_sided(desired_seq, &shared, &rank, &mut adj);
    for row in adj.iter_mut() {
        row.sort_unstable();
        row.dedup();
    }

    // The graph above has a cycle only where an element one branch holds is
    // anchored between two that the merged order swapped.
    let (comp, ncomp) = strongly_connected_components(&adj);

    // Condensation: members, cross-component edges, in-degrees. The members of
    // component `c` are `by_component[starts[c]..starts[c + 1]]`, in vertex order.
    let mut starts = vec![0usize; ncomp + 1];
    for &c in &comp {
        starts[c + 1] += 1;
    }
    for c in 0..ncomp {
        starts[c + 1] += starts[c];
    }
    let mut by_component = vec![0usize; n];
    let mut filled = starts.clone();
    for (v, &c) in comp.iter().enumerate() {
        by_component[filled[c]] = v;
        filled[c] += 1;
    }
    let members = |c: usize| &by_component[starts[c]..starts[c + 1]];
    // Two edges between the same pair of components are both counted and both
    // released, so the condensation needs no deduplication.
    let mut cadj: Vec<Vec<usize>> = vec![Vec::new(); ncomp];
    let mut cindeg = vec![0usize; ncomp];
    for (a, successors) in adj.iter().enumerate() {
        for &b in successors {
            let (ca, cb) = (comp[a], comp[b]);
            if ca != cb {
                cadj[ca].push(cb);
                cindeg[cb] += 1;
            }
        }
    }

    let key = |v: usize| tie_break_key(&inputs.target, &inputs.desired, v);
    let ckey: Vec<(usize, usize, usize)> = (0..ncomp)
        .map(|c| members(c).iter().map(|&v| key(v)).min().unwrap())
        .collect();

    // Topological sort of the condensation (Kahn), emitting a ready component with
    // the smallest key, each serialized internally by the marking rule.
    let mut ready: BinaryHeap<_> = (0..ncomp)
        .filter(|&c| cindeg[c] == 0)
        .map(|c| Reverse((ckey[c], c)))
        .collect();
    let mut out: Vec<usize> = Vec::with_capacity(n);
    while let Some(Reverse((_, c))) = ready.pop() {
        out.extend(order_scc(members(c), &adj, &inputs.target, &inputs.desired));
        for &d in &cadj[c] {
            cindeg[d] -= 1;
            if cindeg[d] == 0 {
                ready.push(Reverse((ckey[d], d)));
            }
        }
    }

    let conflict_ids = if unordered || ncomp < n {
        let marked = inputs.misplaced(&out, n, true);
        (0..n).filter(|&v| marked[v]).collect()
    } else {
        Vec::new()
    };
    (out, conflict_ids)
}

/// Each vertex's position in each input, `None` where the input lacks it.
struct Inputs {
    target: Vec<Option<usize>>,
    desired: Vec<Option<usize>>,
    base: Vec<Option<usize>>,
}

impl Inputs {
    fn new(n: usize, target_seq: &[usize], desired_seq: &[usize], base_seq: &[usize]) -> Inputs {
        let positions = |seq: &[usize]| {
            let mut pos = vec![None; n];
            for (i, &v) in seq.iter().enumerate() {
                pos[v] = Some(i);
            }
            pos
        };
        Inputs {
            target: positions(target_seq),
            desired: positions(desired_seq),
            base: positions(base_seq),
        }
    }

    /// Whether `a` goes before `b`, two vertices both branches hold: where the
    /// branches disagree, the one that changed BASE's order wins, and without
    /// BASE's order to tell which, TARGET does.
    fn shared_before(&self, a: usize, b: usize) -> bool {
        let target_says = self.target[a] < self.target[b];
        if target_says == (self.desired[a] < self.desired[b]) {
            return target_says;
        }
        match (self.base[a], self.base[b]) {
            (Some(x), Some(y)) => y < x,
            _ => target_says,
        }
    }

    /// Mark each vertex `order` places against an order the inputs ask for: the
    /// later vertex of each such pair, and with `both_ends` the earlier one too.
    ///
    /// For `u` placed before `v`, a branch asks for `v` first when it holds `v`
    /// first and either `u` or `v` is missing from BASE or the other branch, or
    /// BASE holds `u` first, or the other branch holds `u` later. Each of those is
    /// a pair of comparisons between `u` and `v`, which one sweep over `order`
    /// finds with a prefix-minimum tree, so the check is O(n log n).
    fn misplaced(&self, order: &[usize], n: usize, both_ends: bool) -> Vec<bool> {
        let mut marked = vec![false; n];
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
                mark_inversions(order, size, earlier, later, both_ends, &mut marked);
            }
        }
        marked
    }
}

/// A vertex's point in one of [`Inputs::misplaced`]'s comparisons, if it has one.
type Coordinates<'a> = &'a dyn Fn(usize) -> Option<(usize, usize)>;

/// Mark each vertex `v` of `order` that some `u` before it beats: `earlier(u)` is
/// above `later(v)` in both coordinates, the first of which is below `size`. With
/// `both_ends`, mark each such `u` as well.
fn mark_inversions(
    order: &[usize],
    size: usize,
    earlier: Coordinates,
    later: Coordinates,
    both_ends: bool,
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
    if both_ends {
        sweep(order.iter().rev().copied(), size, later, earlier, marked);
    }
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

/// A stable merge sort by `before`, which never panics when `before` is not a
/// total order (as the standard sorts may); its result is then only some order.
fn merge_sort(mut items: Vec<usize>, before: impl Fn(usize, usize) -> bool) -> Vec<usize> {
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
                    right < end && (left == middle || before(items[right], items[left]));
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

/// Add the edges that place each element of `seq` that is not in `shared` (it is
/// in one branch only): after the latest element of `shared` that `seq` puts
/// before it, before the earliest it puts after, and after the previous such
/// element. `rank` is each vertex's index in `shared`.
fn anchor_one_sided(
    seq: &[usize],
    shared: &[usize],
    rank: &[Option<usize>],
    adj: &mut [Vec<usize>],
) {
    let mut latest: Option<usize> = None;
    let mut previous: Option<usize> = None;
    for &v in seq {
        if let Some(r) = rank[v] {
            latest = latest.max(Some(r));
            continue;
        }
        if let Some(r) = latest {
            adj[shared[r]].push(v);
        }
        if let Some(u) = previous {
            adj[u].push(v);
        }
        previous = Some(v);
    }
    let mut earliest: Option<usize> = None;
    for &v in seq.iter().rev() {
        match rank[v] {
            Some(r) => earliest = Some(earliest.map_or(r, |e| e.min(r))),
            None => {
                if let Some(r) = earliest {
                    adj[v].push(shared[r]);
                }
            }
        }
    }
}

/// Label every vertex of the graph `adj` with its strongly connected component,
/// numbering the components in order of their smallest vertex. Returns the labels
/// and the number of components.
///
/// Tarjan's algorithm, linear in vertices plus edges, with an explicit stack so an
/// array of thousands of elements cannot overflow the call stack.
fn strongly_connected_components(adj: &[Vec<usize>]) -> (Vec<usize>, usize) {
    const UNVISITED: usize = usize::MAX;
    let n = adj.len();
    let mut index = vec![UNVISITED; n];
    let mut lowlink = vec![0; n];
    let mut on_stack = vec![false; n];
    let mut open: Vec<usize> = Vec::new();
    let mut found = vec![UNVISITED; n];
    let mut next_index = 0;
    let mut ncomp = 0;
    // Each frame is a vertex being visited and how many of its successors it has
    // already followed.
    let mut frames: Vec<(usize, usize)> = Vec::new();
    for root in 0..n {
        if index[root] != UNVISITED {
            continue;
        }
        index[root] = next_index;
        lowlink[root] = next_index;
        next_index += 1;
        open.push(root);
        on_stack[root] = true;
        frames.push((root, 0));
        while let Some(frame) = frames.last_mut() {
            let (v, followed) = *frame;
            if let Some(&w) = adj[v].get(followed) {
                frame.1 += 1;
                if index[w] == UNVISITED {
                    index[w] = next_index;
                    lowlink[w] = next_index;
                    next_index += 1;
                    open.push(w);
                    on_stack[w] = true;
                    frames.push((w, 0));
                } else if on_stack[w] {
                    lowlink[v] = lowlink[v].min(index[w]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                lowlink[parent] = lowlink[parent].min(lowlink[v]);
            }
            if lowlink[v] == index[v] {
                loop {
                    let w = open.pop().expect("v is still on the stack");
                    on_stack[w] = false;
                    found[w] = ncomp;
                    if w == v {
                        break;
                    }
                }
                ncomp += 1;
            }
        }
    }
    // Tarjan finds components sinks-first; renumber them by smallest vertex.
    let mut renumbered = vec![UNVISITED; ncomp];
    let mut next_label = 0;
    let comp = found
        .iter()
        .map(|&c| {
            if renumbered[c] == UNVISITED {
                renumbered[c] = next_label;
                next_label += 1;
            }
            renumbered[c]
        })
        .collect();
    (comp, ncomp)
}

/// A record's identity for keyed matching: the first `keys` field it carries, as a
/// path from the record, and that field's value, borrowed from the record (the field
/// disambiguates `name:"x"` from `id:"x"`).
type Ident<'a, L> = (&'a [String], &'a Node<L>);

/// The [`Ident`] of `e`, or `None` if `e` isn't an object with a candidate field. A
/// nested field is reached through objects only, so an element lacking a step of it,
/// or holding anything else there, a list included, does not carry it.
/// The engine's matching and the collapse check's both go through it, so the two
/// agree on what a key is.
pub(super) fn key_of<'a, L: Leaf>(e: &'a Node<L>, keys: &'a [ManagedPath]) -> Option<Ident<'a, L>> {
    keys.iter()
        .find_map(|field| Some((&field[..], e.get_path(field)?)))
}

/// Whether every element of `seq` is an object carrying a candidate key field.
fn all_keyed<L: Leaf>(seq: &[Node<L>], keys: &[ManagedPath]) -> bool {
    seq.iter().all(|e| key_of(e, keys).is_some())
}

/// Three-way membership merge of two arrays (membership only, abstracting away
/// order). An element survives iff it is present in TARGET or DESIRED and was
/// deleted on *neither* branch relative to BASE: a BASE element dropped from
/// DESIRED is pruned, a BASE element the user removed from TARGET stays removed,
/// and an insertion on either side is kept. Without `prune` nothing TARGET holds is
/// dropped. Survivors are emitted in TARGET order, then DESIRED-only insertions
/// appended. Membership is by value equality, so duplicate values collapse (an
/// ordered set, not a bag). Returns the survivors as indexes into
/// `values.distinct`.
fn membership_merge<L: Leaf>(values: &Interned<'_, L>, prune: bool) -> Vec<usize> {
    let held_in = |seq: &[usize]| {
        let mut held = vec![false; values.distinct.len()];
        for &value in seq {
            held[value] = true;
        }
        held
    };
    let (in_target, in_desired, in_base) = (
        held_in(&values.target),
        held_in(&values.desired),
        held_in(&values.base),
    );

    let mut kept = vec![false; values.distinct.len()];
    let mut out = Vec::new();
    // TARGET order first: keep each element unless pruning and it is a BASE element
    // that DESIRED dropped (a managed deletion).
    for &e in &values.target {
        let dropped_from_desired = prune && in_base[e] && !in_desired[e];
        if !dropped_from_desired && !std::mem::replace(&mut kept[e], true) {
            out.push(e);
        }
    }
    // Then DESIRED-only insertions, in DESIRED order -- but a BASE element the user
    // already removed from TARGET stays removed (don't resurrect it).
    for &e in &values.desired {
        let removed_from_target = in_base[e] && !in_target[e];
        if !removed_from_target && !std::mem::replace(&mut kept[e], true) {
            out.push(e);
        }
    }
    out
}

/// The fixed tie-break between vertices that are otherwise free to go in either
/// order: earliest in TARGET, then in DESIRED, then by index.
fn tie_break_key(
    target_pos: &[Option<usize>],
    desired_pos: &[Option<usize>],
    v: usize,
) -> (usize, usize, usize) {
    (
        target_pos[v].unwrap_or(usize::MAX),
        desired_pos[v].unwrap_or(usize::MAX),
        v,
    )
}

/// Serialize the vertices of one strongly connected component. A trivial (size-1)
/// component is the vertex itself; a cycle is emitted by a marking rule -- start
/// from the vertices first in TARGET or DESIRED, follow successor edges, and mark
/// each emitted vertex's successors as eligible -- so the intra-cycle order follows
/// an actual input rather than inventing one. Ties break by [`tie_break_key`].
fn order_scc(
    members: &[usize],
    adj: &[Vec<usize>],
    target_pos: &[Option<usize>],
    desired_pos: &[Option<usize>],
) -> Vec<usize> {
    if members.len() == 1 {
        return vec![members[0]];
    }
    let key = |v: usize| tie_break_key(target_pos, desired_pos, v);
    // Both ordered by key, which ends in the vertex: the members not yet emitted,
    // and those of them that are marked.
    let mut remaining: BTreeSet<(usize, usize, usize)> = members.iter().map(|&v| key(v)).collect();
    let mut marked: BTreeSet<(usize, usize, usize)> = BTreeSet::new();
    // Mark the vertex first in TARGET and the vertex first in DESIRED.
    if let Some(&v) = members
        .iter()
        .filter(|&&v| target_pos[v].is_some())
        .min_by_key(|&&v| target_pos[v].unwrap())
    {
        marked.insert(key(v));
    }
    if let Some(&v) = members
        .iter()
        .filter(|&&v| desired_pos[v].is_some())
        .min_by_key(|&&v| desired_pos[v].unwrap())
    {
        marked.insert(key(v));
    }

    let mut successors: Vec<(usize, usize, usize)> = Vec::new();
    let mut out: Vec<usize> = Vec::with_capacity(members.len());
    // Prefer a marked successor of the last-emitted vertex; else any marked
    // remaining vertex; else (defensive) the smallest-key remaining vertex.
    while let Some(pick) = successors
        .iter()
        .min()
        .or_else(|| marked.first())
        .or_else(|| remaining.first())
        .copied()
    {
        let (_, _, v) = pick;
        out.push(v);
        remaining.remove(&pick);
        marked.remove(&pick);
        successors.clear();
        for &s in &adj[v] {
            if remaining.contains(&key(s)) {
                marked.insert(key(s));
                successors.push(key(s));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{gts_order, order_scc, strongly_connected_components, tie_break_key, value_merge};
    use crate::value::{Leaf, Node};
    use std::cell::Cell;
    use std::collections::HashSet;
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

        let (merged, warnings) = value_merge(&target, &desired, &base, true);

        let hashed = LEAVES_HASHED.with(Cell::get);
        assert_eq!(hashed, target.len() + desired.len() + base.len());
        assert_eq!(merged, leaves((1..n).rev().collect()));
        let rendered: Vec<String> = warnings.iter().map(|w| w.render(".")).collect();
        assert_eq!(rendered.len(), 1, "only the repeat: {rendered:?}");
    }

    /// The components by brute force, numbered the same way: a Warshall
    /// reachability closure, grouping vertices that reach each other.
    fn components_by_closure(adj: &[Vec<usize>]) -> (Vec<usize>, usize) {
        let n = adj.len();
        let mut reach = vec![vec![false; n]; n];
        for (v, row) in reach.iter_mut().enumerate() {
            row[v] = true;
        }
        for (a, successors) in adj.iter().enumerate() {
            for &b in successors {
                reach[a][b] = true;
            }
        }
        for k in 0..n {
            let row_k = reach[k].clone();
            for row_i in reach.iter_mut() {
                if row_i[k] {
                    for (j, &reachable) in row_k.iter().enumerate() {
                        if reachable {
                            row_i[j] = true;
                        }
                    }
                }
            }
        }
        let mut comp = vec![usize::MAX; n];
        let mut ncomp = 0;
        for v in 0..n {
            if comp[v] != usize::MAX {
                continue;
            }
            comp[v] = ncomp;
            for u in (v + 1)..n {
                if comp[u] == usize::MAX && reach[v][u] && reach[u][v] {
                    comp[u] = ncomp;
                }
            }
            ncomp += 1;
        }
        (comp, ncomp)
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

    #[test]
    fn components_match_a_reachability_closure() {
        let mut rng = Lcg(1);
        let mut compared = 0;
        for _ in 0..2000 {
            let n = rng.below(24);
            let edge_count = if n == 0 { 0 } else { rng.below(3 * n + 1) };
            let mut adj = vec![Vec::new(); n];
            for _ in 0..edge_count {
                let from = rng.below(n);
                adj[from].push(rng.below(n));
            }
            for row in adj.iter_mut() {
                row.sort_unstable();
                row.dedup();
            }
            assert_eq!(
                strongly_connected_components(&adj),
                components_by_closure(&adj),
                "graph: {adj:?}"
            );
            compared += 1;
        }
        assert_eq!(compared, 2000);
    }

    #[test]
    fn components_of_a_long_cycle_and_chain_do_not_overflow_the_stack() {
        let n = 100_000;
        let cycle: Vec<Vec<usize>> = (0..n).map(|v| vec![(v + 1) % n]).collect();
        assert_eq!(strongly_connected_components(&cycle), (vec![0; n], 1));
        let chain: Vec<Vec<usize>> = (0..n)
            .map(|v| if v + 1 < n { vec![v + 1] } else { Vec::new() })
            .collect();
        assert_eq!(strongly_connected_components(&chain), ((0..n).collect(), n));
    }

    /// A random sequence of distinct vertices below `n`, of random length.
    fn random_sequence(rng: &mut Lcg, n: usize) -> Vec<usize> {
        let mut vertices: Vec<usize> = (0..n).filter(|_| rng.below(4) != 0).collect();
        for i in (1..vertices.len()).rev() {
            vertices.swap(i, rng.below(i + 1));
        }
        vertices
    }

    /// `order_scc`'s marking rule by brute force: every pick rescans the vertices
    /// not yet emitted.
    fn order_scc_by_scan(
        members: &[usize],
        adj: &[Vec<usize>],
        target_pos: &[Option<usize>],
        desired_pos: &[Option<usize>],
    ) -> Vec<usize> {
        let key = |v: usize| tie_break_key(target_pos, desired_pos, v);
        let mut marked: HashSet<usize> = HashSet::new();
        let first_in = |pos: &[Option<usize>]| {
            members
                .iter()
                .copied()
                .filter(|&v| pos[v].is_some())
                .min_by_key(|&v| pos[v])
        };
        marked.extend(first_in(target_pos));
        marked.extend(first_in(desired_pos));
        let mut remaining: HashSet<usize> = members.iter().copied().collect();
        let mut queue: Vec<usize> = Vec::new();
        let mut out = Vec::new();
        while !remaining.is_empty() {
            let pick = queue
                .iter()
                .copied()
                .filter(|v| remaining.contains(v) && marked.contains(v))
                .min_by_key(|&v| key(v))
                .or_else(|| {
                    remaining
                        .iter()
                        .copied()
                        .filter(|v| marked.contains(v))
                        .min_by_key(|&v| key(v))
                })
                .or_else(|| remaining.iter().copied().min_by_key(|&v| key(v)))
                .unwrap();
            out.push(pick);
            remaining.remove(&pick);
            queue.clear();
            for &s in &adj[pick] {
                if remaining.contains(&s) {
                    marked.insert(s);
                    queue.push(s);
                }
            }
        }
        out
    }

    #[test]
    fn scc_order_matches_a_scan() {
        let mut rng = Lcg(7);
        let mut compared = 0;
        for _ in 0..2000 {
            let n = rng.below(24);
            let edge_count = if n == 0 { 0 } else { rng.below(3 * n + 1) };
            let mut adj = vec![Vec::new(); n];
            for _ in 0..edge_count {
                let from = rng.below(n);
                adj[from].push(rng.below(n));
            }
            for row in adj.iter_mut() {
                row.sort_unstable();
                row.dedup();
            }
            let positions = |seq: Vec<usize>| {
                let mut pos = vec![None; n];
                for (i, v) in seq.into_iter().enumerate() {
                    pos[v] = Some(i);
                }
                pos
            };
            let target_pos = positions(random_sequence(&mut rng, n));
            let desired_pos = positions(random_sequence(&mut rng, n));
            let (comp, ncomp) = strongly_connected_components(&adj);
            for c in 0..ncomp {
                let members: Vec<usize> = (0..n).filter(|&v| comp[v] == c).collect();
                if members.len() < 2 {
                    continue;
                }
                assert_eq!(
                    order_scc(&members, &adj, &target_pos, &desired_pos),
                    order_scc_by_scan(&members, &adj, &target_pos, &desired_pos),
                    "members: {members:?}, graph: {adj:?}"
                );
                compared += 1;
            }
        }
        assert_eq!(compared, 1324);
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
