//! Array-combining strategies for the reconcile engine.
//!
//! `deep_merge` delegates every array-vs-array case here; the strategy decides
//! whether DESIRED's list replaces, appends to, or unions with TARGET's -- or, for
//! `Merge`, reconciles element membership three-way against BASE. `Merge` matches
//! elements by whole value by default, or -- when a key field is configured and
//! every element of both sides is an object carrying it -- by that key, deep-merging
//! the matched records.

use super::{reconcile, ArrayStrategy, ManagedPath, Options};
use crate::render::render_selector;
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Source, Step, Warning, WarningKind};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::hash::Hash;

/// Combine a TARGET array with a DESIRED array per `opts.arrays`, returning the
/// new element list and any [`Warning`]s (each with a path *relative to*
/// this array -- empty for a cross-over reorder of the array itself, a
/// `[field=value]` element selector for a conflict nested inside a keyed record).
/// `base` is the merge ancestor at this path (used only by `Merge`); only `Merge`
/// can conflict. `path` is this array's full object-key path from the reconcile
/// root -- used to resolve per-path merge keys.
pub(super) fn combine<L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    base: Option<&Node<L>>,
    opts: &Options,
    path: &ManagedPath,
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
    match opts.arrays {
        // Atomic: DESIRED's array wins wholesale.
        ArrayStrategy::Replace => (desired.to_vec(), Vec::new()),
        // Append DESIRED onto TARGET, keeping order and duplicates.
        ArrayStrategy::Concat => {
            let mut out = target.to_vec();
            out.extend(desired.iter().cloned());
            (out, Vec::new())
        }
        // Union ignoring order: keep TARGET's elements, append any DESIRED
        // element not already present (dedup by value).
        ArrayStrategy::Set => {
            // Membership set of what's already present, so each DESIRED element is
            // an O(1) lookup instead of an O(N) `out.contains` scan. `seen`
            // borrows the (immutable) input slices, so pushing clones into the
            // separate `out` vec doesn't alias it. Seeding with TARGET then
            // inserting each DESIRED element in order preserves the exact
            // semantics: keep TARGET's elements, append DESIRED elements not
            // already present, first occurrence wins (a repeated DESIRED value is
            // inserted once, since its first occurrence is already in `seen`).
            let mut out = target.to_vec();
            let mut seen: HashSet<&Node<L>> = target.iter().collect();
            for e in desired {
                if seen.insert(e) {
                    out.push(e.clone());
                }
            }
            // DESIRED's own repeats only: a DESIRED element equal to a TARGET one
            // is the union working as asked, not a collapse.
            let warnings = value_duplicates(desired, &out, Source::Desired);
            (out, warnings)
        }
        // Three-way, move-aware merge against BASE -- the only strategy that can
        // conflict. BASE elements only matter when BASE is itself an array here;
        // anything else (absent / type change) leaves membership a plain two-way
        // union, matching `Set`.
        ArrayStrategy::Merge => {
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
    }
}

/// The merge-key fields `merge` matches the elements of these two arrays by, or
/// `None` when it matches them by whole value: keyed only under `merge`, with a
/// candidate configured for the array at `path` and carried by every element of
/// both sides. The one place that decides, so the collapse check in
/// [`crate::backend`] sees each array matched exactly as the engine matched it.
pub(crate) fn merge_key_fields<'o, L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    opts: &'o Options,
    path: &ManagedPath,
) -> Option<&'o [String]> {
    let keys = opts.merge_keys.candidates(path);
    let keyed = opts.arrays == ArrayStrategy::Merge
        && !keys.is_empty()
        && all_keyed(target, keys)
        && all_keyed(desired, keys);
    keyed.then_some(keys)
}

/// Move-aware three-way merge of two arrays via a generalized topological sort
/// (GTS). Elements are matched by **identity** -- the whole value by default, or,
/// when [`merge_key_fields`] found `keys`, by the first of them each element
/// carries (a keyed record). Matched keyed records are three-way *merged* (fields
/// reconciled); value-matched elements are taken as-is. Returns the ordered
/// survivors and any [`Warning`]s (a contradictory cross-over cycle at this array,
/// plus, in keyed mode, conflicts nested inside a merged record).
fn ordered_merge<L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    base: &[Node<L>],
    opts: &Options,
    keys: Option<&[String]>,
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
    match keys {
        Some(keys) => keyed_merge(target, desired, base, opts, keys),
        None => value_merge(target, desired, base),
    }
}

/// Value-identity merge: survivors are the membership set (by value); each is
/// emitted as-is. Elements are whole values (no recursion), so the only possible
/// conflict is a cross-over reorder of the array itself.
fn value_merge<L: Leaf>(
    target: &[Node<L>],
    desired: &[Node<L>],
    base: &[Node<L>],
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
    let verts = membership_merge(target, desired, base);
    let vertex_of: HashMap<&Node<L>, usize> =
        verts.iter().enumerate().map(|(i, &v)| (v, i)).collect();
    let id_of = |e: &Node<L>| vertex_of.get(e).copied();
    let survivors = verts.into_iter().map(Cow::Borrowed).collect();
    let (out, mut warnings) = assemble(id_of, survivors, target, desired, base);
    warnings.extend(value_duplicates(target, &out, Source::Target));
    warnings.extend(value_duplicates(desired, &out, Source::Desired));
    (out, warnings)
}

/// Key-identity merge: elements are matched by the first present `keys` field.
/// Survivors are the membership set of *keys*; each survivor's value is the
/// three-way merge of the matched objects (or the lone side's object when present
/// on only one branch). A conflict *inside* a merged record is surfaced too, with
/// a `[field=value]` element selector prepended to its path so it locates down to
/// the record (e.g. `[name="web"].tags`).
fn keyed_merge<'a, L: Leaf>(
    target: &'a [Node<L>],
    desired: &'a [Node<L>],
    base: &'a [Node<L>],
    opts: &Options,
    keys: &[String],
) -> (Vec<Node<L>>, Vec<Warning<L>>) {
    let key = |e| key_of(e, keys);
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

    // Survivor keys, in membership order (the `membership_merge` rule, on keys).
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
        let dropped_from_desired = records.base.is_some() && records.desired.is_none();
        if !dropped_from_desired {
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
                    field: field.to_string(),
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

    let id_of = |e: &Node<L>| key_of(e, keys).and_then(|k| by_key.get(&k)?.survivor_index);
    let (out, mut conflicts) = assemble(id_of, merged, target, desired, base);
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

/// Warn for each element `seq` holds more than once under value identity, saying
/// how many survived in `out`. Membership is a set, so repeats cannot all survive,
/// and where the value was pruned as well none do.
///
/// Borrows throughout: an array with no repeats -- almost all of them -- costs a
/// pass and a `HashSet`, `out` is counted only once there is a repeat, and nothing
/// is cloned unless there is something to report. The path is empty, relative to
/// this array, as callers expect.
fn value_duplicates<L: Leaf>(seq: &[Node<L>], out: &[Node<L>], source: Source) -> Vec<Warning<L>> {
    let held = tally(seq);
    let mut kept_counts = None;
    let mut reported: HashSet<&Node<L>> = HashSet::new();
    let mut warnings = Vec::new();
    for element in seq {
        if held[element] < 2 || !reported.insert(element) {
            continue;
        }
        let kept = kept_counts
            .get_or_insert_with(|| tally(out))
            .get(element)
            .copied()
            .unwrap_or(0);
        // `out` can keep every repeat (the `set` arm starts from TARGET, duplicates
        // and all), and a warning that announces a loss that did not happen is
        // worse than none.
        if kept >= held[element] {
            continue;
        }
        warnings.push(Warning {
            path: DiagnosticPath::new(),
            kind: WarningKind::DuplicateCollapsed {
                source,
                identity: element.to_string(),
                matched: element.clone(),
                key: None,
                held: held[element],
                kept,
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
    keys: &[String],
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
                identity: render_selector(field, value),
                matched: (*value).clone(),
                key: Some(field.to_string()),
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

/// Shared GTS assembly: given a map from an input element to its survivor index
/// (`id_of`) and the output value per survivor (`merged`), order the survivors
/// move-aware and report any cross-over cycle as a single
/// warning at this array (empty path -- callers prepend the array's own key).
///
/// Each survivor is moved into the result, or copied there if it is borrowed from
/// an input, so the array is held once while it is assembled.
fn assemble<L: Leaf>(
    id_of: impl Fn(&Node<L>) -> Option<usize>,
    merged: Vec<Cow<'_, Node<L>>>,
    target: &[Node<L>],
    desired: &[Node<L>],
    base: &[Node<L>],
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
    let restrict = |seq: &[Node<L>]| -> Vec<usize> {
        let mut seen = vec![false; n];
        let mut out: Vec<usize> = Vec::new();
        for e in seq {
            if let Some(i) = id_of(e) {
                if !std::mem::replace(&mut seen[i], true) {
                    out.push(i);
                }
            }
        }
        out
    };
    let (order, conflict_ids) =
        gts_order(n, &restrict(target), &restrict(desired), &restrict(base));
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

/// The index-only generalized topological sort over `n` vertices, given the three
/// inputs as vertex-index sequences (`target_seq`, `desired_seq`, `base_seq`).
/// Fixed tie-break: earliest in TARGET, then DESIRED, then index -- deterministic
/// and idempotent.
///
/// Returns `(order, conflict_ids)`:
/// - `order`: the `n` vertex indices in merged order (a permutation of `0..n`).
/// - `conflict_ids`: the vertex indices caught in a contradictory cross-over
///   cycle (a strongly connected component of size > 1), empty when there is no
///   conflict. These are still placed in `order`; the list only flags that their
///   relative order was resolved arbitrarily.
fn gts_order(
    n: usize,
    target_seq: &[usize],
    desired_seq: &[usize],
    base_seq: &[usize],
) -> (Vec<usize>, Vec<usize>) {
    // Position of each vertex within a restricted sequence (None if absent). The
    // transitive closure of a linear chain is just its order, so "a precedes b in
    // sequence j" (i.e. `Ej+`) is the O(1) test `pos_j[a] < pos_j[b]`.
    let positions = |seq: &[usize]| -> Vec<Option<usize>> {
        let mut p = vec![None; n];
        for (i, &v) in seq.iter().enumerate() {
            p[v] = Some(i);
        }
        p
    };
    let target_pos = positions(target_seq);
    let desired_pos = positions(desired_seq);
    let base_pos = positions(base_seq);
    let prec = |p: &[Option<usize>], a: usize, b: usize| matches!((p[a], p[b]), (Some(x), Some(y)) if x < y);

    // Steps 3-4: merged immediate-successor edges. An immediate edge from one
    // branch is dropped iff BASE ordered that pair transitively but the *other*
    // branch transitively reversed/deleted it:
    //   Em = (E1 \ (Eb+ \ E2+)) ∪ (E2 \ (Eb+ \ E1+))
    // A row may repeat an edge until the rows are sorted and deduped below.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for w in target_seq.windows(2) {
        let (a, b) = (w[0], w[1]);
        if prec(&base_pos, a, b) && !prec(&desired_pos, a, b) {
            continue;
        }
        adj[a].push(b);
    }
    for w in desired_seq.windows(2) {
        let (a, b) = (w[0], w[1]);
        if prec(&base_pos, a, b) && !prec(&target_pos, a, b) {
            continue;
        }
        adj[a].push(b);
    }

    // Steps 5-6: re-add non-contradictory transitive order that a cross-over move
    // dropped. For a vertex with no incoming edge, connect its closest common
    // predecessor (before it in *both* branches, nearest in TARGET); for no
    // outgoing edge, its closest common successor.
    // Sound to snapshot has-incoming before the loop: every edge this loop adds is
    // `(ccp, v)` -- target the vertex being processed -- so it can only give an
    // already-visited vertex an incoming edge, never change a later one's status.
    let mut has_incoming = vec![false; n];
    for &b in adj.iter().flatten() {
        has_incoming[b] = true;
    }
    let common_predecessors = closest_common_predecessors(n, target_seq, desired_seq);
    for (v, ccp) in common_predecessors.into_iter().enumerate() {
        if has_incoming[v] {
            continue;
        }
        if let Some(u) = ccp {
            adj[u].push(v);
        }
    }
    // Has-outgoing is read after the incoming pass, whose `(ccp, v)` edges have
    // arbitrary sources and so count here. Reading it as this pass goes is the
    // same as a snapshot: the edges it adds are all `(v, ccs)` -- source the
    // vertex being processed -- and so never change a later vertex's status.
    let reversed = |seq: &[usize]| seq.iter().rev().copied().collect::<Vec<usize>>();
    let common_successors =
        closest_common_predecessors(n, &reversed(target_seq), &reversed(desired_seq));
    for (v, ccs) in common_successors.into_iter().enumerate() {
        if !adj[v].is_empty() {
            continue;
        }
        if let Some(u) = ccs {
            adj[v].push(u);
        }
    }

    // Sort and dedup each row, for determinism.
    for row in adj.iter_mut() {
        row.sort_unstable();
        row.dedup();
    }

    // Step 7: strongly connected components.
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
    // A component with more than one vertex is a cycle: TARGET and DESIRED
    // reordered those elements contradictorily (a cross-over move).
    let conflict_ids: Vec<usize> = {
        let mut ids: Vec<usize> = (0..ncomp)
            .map(members)
            .filter(|m| m.len() > 1)
            .flatten()
            .copied()
            .collect();
        ids.sort_unstable();
        ids
    };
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

    let key = |v: usize| tie_break_key(&target_pos, &desired_pos, v);
    let ckey: Vec<(usize, usize, usize)> = (0..ncomp)
        .map(|c| members(c).iter().map(|&v| key(v)).min().unwrap())
        .collect();

    // Step 8: topological sort of the condensation (Kahn), emitting a ready
    // component with the smallest key, each serialized internally by the marking
    // rule.
    let mut ready: BinaryHeap<_> = (0..ncomp)
        .filter(|&c| cindeg[c] == 0)
        .map(|c| Reverse((ckey[c], c)))
        .collect();
    let mut out: Vec<usize> = Vec::with_capacity(n);
    while let Some(Reverse((_, c))) = ready.pop() {
        out.extend(order_scc(members(c), &adj, &target_pos, &desired_pos));
        for &d in &cadj[c] {
            cindeg[d] -= 1;
            if cindeg[d] == 0 {
                ready.push(Reverse((ckey[d], d)));
            }
        }
    }
    (out, conflict_ids)
}

/// Each vertex's closest common predecessor: of the vertices before it in both
/// `first` and `second`, the one nearest it in `first`. `None` for a vertex missing
/// from either sequence or with no such predecessor. Run on both sequences
/// reversed, it gives each vertex's closest common successor instead.
///
/// One pass over `first`, with a Fenwick tree indexed by position in `second`
/// holding the latest `first` position seen there, so a vertex's answer is a prefix
/// maximum over the `second` positions before its own.
fn closest_common_predecessors(n: usize, first: &[usize], second: &[usize]) -> Vec<Option<usize>> {
    let mut second_pos = vec![None; n];
    for (i, &v) in second.iter().enumerate() {
        second_pos[v] = Some(i);
    }
    // One-based tree; a node holds one more than a `first` position, 0 for none.
    let mut latest = vec![0usize; second.len() + 1];
    let mut closest = vec![None; n];
    for (first_index, &v) in first.iter().enumerate() {
        let Some(second_index) = second_pos[v] else {
            continue;
        };
        let mut best = 0;
        let mut node = second_index;
        while node > 0 {
            best = best.max(latest[node]);
            node &= node - 1;
        }
        closest[v] = best.checked_sub(1).map(|position| first[position]);
        let mut node = second_index + 1;
        while node < latest.len() {
            latest[node] = first_index + 1;
            node += node & node.wrapping_neg();
        }
    }
    closest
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

/// A record's identity for keyed matching: the first `keys` field it carries and
/// that field's value, borrowed from the record (the field disambiguates `name:"x"`
/// from `id:"x"`).
type Ident<'a, L> = (&'a str, &'a Node<L>);

/// The [`Ident`] of `e`, or `None` if `e` isn't an object with a candidate field.
/// The engine's matching and the collapse check's both go through it, so the two
/// agree on what a key is.
pub(crate) fn key_of<'a, L: Leaf>(e: &'a Node<L>, keys: &[String]) -> Option<Ident<'a, L>> {
    let map = e.as_map()?;
    keys.iter()
        .find_map(|f| map.get_key_value(f).map(|(f, v)| (f.as_str(), v)))
}

/// Whether every element of `seq` is an object carrying a candidate key field.
fn all_keyed<L: Leaf>(seq: &[Node<L>], keys: &[String]) -> bool {
    seq.iter().all(|e| key_of(e, keys).is_some())
}

/// Three-way membership merge of two arrays (membership only, abstracting away
/// order). An element survives iff it is present in TARGET or DESIRED and was
/// deleted on *neither* branch relative to BASE: a BASE element dropped from
/// DESIRED is pruned, a BASE element the user removed from TARGET stays removed,
/// and an insertion on either side is kept. Survivors are emitted in TARGET order,
/// then DESIRED-only insertions appended. Membership is by value equality, so
/// duplicate values collapse (an ordered set, not a bag).
fn membership_merge<'a, L: Leaf>(
    target: &'a [Node<L>],
    desired: &'a [Node<L>],
    base: &[Node<L>],
) -> Vec<&'a Node<L>> {
    let in_base: HashSet<&Node<L>> = base.iter().collect();
    let in_target: HashSet<&Node<L>> = target.iter().collect();
    let in_desired: HashSet<&Node<L>> = desired.iter().collect();

    let mut kept: HashSet<&Node<L>> = HashSet::new();
    let mut out: Vec<&Node<L>> = Vec::new();
    // TARGET order first: keep each element unless it is a BASE element that
    // DESIRED dropped (a managed deletion).
    for e in target {
        let dropped_from_desired = in_base.contains(e) && !in_desired.contains(e);
        if !dropped_from_desired && kept.insert(e) {
            out.push(e);
        }
    }
    // Then DESIRED-only insertions, in DESIRED order -- but a BASE element the user
    // already removed from TARGET stays removed (don't resurrect it).
    for e in desired {
        let removed_from_target = in_base.contains(e) && !in_target.contains(e);
        if !removed_from_target && kept.insert(e) {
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
    use super::{
        closest_common_predecessors, gts_order, order_scc, strongly_connected_components,
        tie_break_key,
    };
    use std::collections::HashSet;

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

    /// The closest common predecessor and successor by brute force: every vertex
    /// before (after) `v` in both sequences, nearest in `first`.
    fn closest_common_by_scan(
        n: usize,
        first: &[usize],
        second: &[usize],
    ) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
        let pos = |seq: &[usize], v: usize| seq.iter().position(|&u| u == v);
        let before = |seq: &[usize], u: usize, v: usize| matches!((pos(seq, u), pos(seq, v)), (Some(x), Some(y)) if x < y);
        let predecessors = (0..n)
            .map(|v| {
                (0..n)
                    .filter(|&u| before(first, u, v) && before(second, u, v))
                    .max_by_key(|&u| pos(first, u))
            })
            .collect();
        let successors = (0..n)
            .map(|v| {
                (0..n)
                    .filter(|&u| before(first, v, u) && before(second, v, u))
                    .min_by_key(|&u| pos(first, u))
            })
            .collect();
        (predecessors, successors)
    }

    #[test]
    fn closest_common_neighbours_match_a_scan() {
        let mut rng = Lcg(51);
        let mut compared = 0;
        for _ in 0..2000 {
            let n = rng.below(24);
            let first = random_sequence(&mut rng, n);
            let second = random_sequence(&mut rng, n);
            let reversed = |seq: &[usize]| seq.iter().rev().copied().collect::<Vec<usize>>();
            let (predecessors, successors) = closest_common_by_scan(n, &first, &second);
            assert_eq!(
                closest_common_predecessors(n, &first, &second),
                predecessors,
                "first: {first:?}, second: {second:?}"
            );
            assert_eq!(
                closest_common_predecessors(n, &reversed(&first), &reversed(&second)),
                successors,
                "first: {first:?}, second: {second:?}"
            );
            compared += predecessors.iter().chain(&successors).flatten().count();
        }
        assert_eq!(compared, 16_399);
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

    // One vertex is the closest common predecessor of half a million others, which
    // all lose both incoming edges, so it gets an edge to each.
    #[test]
    fn ordering_a_vertex_with_many_successors_scales() {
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
            .chain((1..=pairs).flat_map(|i| [2 * i, 2 * i - 1]))
            .collect();
        assert_eq!(order, expected);
        assert!(conflict.is_empty());
    }

    /// Run `gts_order` over space-separated element names and render its result
    /// the same way, as `(order, conflict)`. A name's vertex index is its
    /// position in TARGET (then any DESIRED-only name), which is how `assemble`
    /// numbers survivors.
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

    // TARGET pulled `c` ahead of `d`; DESIRED pulled `e` to the front and pushed
    // `b` to the end. That drops both immediate edges into `c` -- TARGET's `b ->
    // c` (DESIRED reversed it) and DESIRED's `d -> c` (TARGET reversed it) --
    // leaving `c` a source the tie-break would emit first, ahead of the `a` that
    // both branches keep before it. Step 5 re-adds `a -> c`; without it the
    // order is `c e a b d`.
    #[test]
    fn ccp_connects_a_source_to_its_common_predecessor() {
        assert_eq!(
            order("a b d c e", "a b c d e", "e a d c b"),
            ("e a c b d".to_string(), String::new())
        );
    }

    // `d` is a source with two common predecessors, `a` and `b`. Step 5 takes the
    // closest, `b`, so `d` waits for it; the farther `a` would leave `d` free to
    // be emitted second, as `a d f b c e`.
    #[test]
    fn ccp_takes_the_closest_of_several_common_predecessors() {
        assert_eq!(
            order("a b c e d f", "a b c d e f", "a f b e d c"),
            ("a f b d c e".to_string(), String::new())
        );
    }

    // The re-added edge can contradict order already derived from the immediate
    // edges: here `c -> d -> a` is settled, and both branches also keep `a`
    // before `c`. Step 5 adds `a -> c`, closing the cycle that step 7 reports as
    // a contradictory reorder; without it the three sort cleanly as `c d a b e`.
    #[test]
    fn ccp_reconnection_can_close_a_contradictory_cycle() {
        assert_eq!(
            order("a b d e c", "a b c d e", "d a e c b"),
            ("a c d b e".to_string(), "a c d".to_string())
        );
    }

    // Mirror of the predecessor case: TARGET pulled `a` ahead of `b`, DESIRED
    // pulled `c` and `e` to the front, dropping both immediate edges out of `b`
    // and leaving it a sink the tie-break would emit last -- behind the `d` both
    // branches keep after it. Step 6 re-adds `b -> d`; without it the order is
    // `a c d e b`.
    #[test]
    fn ccs_connects_a_sink_to_its_common_successor() {
        assert_eq!(
            order("b a c d e", "a b c d e", "c e b a d"),
            ("a c e b d".to_string(), String::new())
        );
    }

    // The same list with a trailing `f`, so the sink `b` has two common
    // successors, `d` and `f`. Step 6 takes the closest, `d`, which pulls `b`
    // ahead of it; the farther `f` would constrain nothing already settled and
    // leave the order at `a c d e b f`.
    #[test]
    fn ccs_takes_the_closest_of_several_common_successors() {
        assert_eq!(
            order("b a c d e f", "a b c d e f", "c e b a d f"),
            ("a c e b d f".to_string(), String::new())
        );
    }

    // And the mirror of the cycle: `d -> e -> b` is settled from the immediate
    // edges, while both branches keep `b` before `d`. Step 6's `b -> d` closes
    // the cycle; without it the order is `a c d e b` with nothing reported.
    #[test]
    fn ccs_reconnection_can_close_a_contradictory_cycle() {
        assert_eq!(
            order("b a c e d", "a b c d e", "c e b a d"),
            ("a c b d e".to_string(), "b d e".to_string())
        );
    }
}
