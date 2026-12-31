//! Pure three-way reconcile algorithm -- no I/O.
//!
//! TARGET (the live file), DESIRED (the managed subset), BASE (what we applied
//! last time). Arrays and scalars are leaves of the managed path, so a managed
//! list dropped from DESIRED is pruned as a whole; an array both sides hold is
//! merged element by element, three-way against BASE (SPEC section 5).

use crate::value::{Leaf, Node};
use crate::warning::{Step, Warning, WarningKind};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

mod arrays;
pub(crate) mod collapse;
pub(crate) mod merged;
mod pairing;
mod path_spec;
mod uncarried;

pub(crate) use pairing::Pairing;
use path_spec::{quoting_hint, scope_end, split_path};

/// What the engine can address, and so manage: a sequence of object keys. Arrays
/// and scalars are atomic leaves, so nothing inside an array is separately managed
/// and this path never descends into one. Distinct from `std::path::Path` -- this
/// addresses keys, not files.
///
/// A warning that has to point past an array uses
/// [`crate::warning::DiagnosticPath`] instead, so a key here is only ever a key.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct ManagedPath(Vec<String>);

impl ManagedPath {
    /// An empty path (the document root).
    pub(crate) fn new() -> ManagedPath {
        ManagedPath(Vec::new())
    }

    /// Append a key.
    pub(crate) fn push(&mut self, key: String) {
        self.0.push(key);
    }

    /// Drop the last key.
    pub(crate) fn pop(&mut self) {
        self.0.pop();
    }

    /// The path of the first `n` keys (a proper ancestor when `n < len`).
    fn prefix(&self, n: usize) -> ManagedPath {
        ManagedPath(self.0[..n].to_vec())
    }
}

impl FromIterator<String> for ManagedPath {
    fn from_iter<I: IntoIterator<Item = String>>(keys: I) -> ManagedPath {
        ManagedPath(keys.into_iter().collect())
    }
}

impl std::ops::Deref for ManagedPath {
    type Target = [String];
    fn deref(&self) -> &[String] {
        &self.0
    }
}

/// Which field(s) identify the elements of an object-array, so the array merge
/// can match a keyed record across TARGET/DESIRED/BASE (and deep-merge its fields)
/// instead of matching by whole-value equality.
///
/// `global` candidates apply to any keyable array not covered by a `scoped` rule.
/// A scoped rule is keyed by the array's **full path** from the reconcile root
/// (matched by an exact object-key path). Empty everywhere = match by whole value
/// (the default behavior).
#[derive(Clone, Default)]
pub struct MergeKeys {
    /// Candidate key fields applied to any keyable object-array, each a path from
    /// the record.
    global: Vec<ManagedPath>,
    /// Per-path overrides: the array's full object-key path (from the reconcile
    /// root) -> candidate fields. Arrays are atomic in this path model, so a path
    /// addresses within one array-free subtree; a matched keyed record is its own
    /// subtree, so a scope anchors at the document root or the nearest such record.
    scoped: HashMap<ManagedPath, Vec<ManagedPath>>,
    /// Each scope's path beside its `PATH` as the user wrote it, in the order given,
    /// so a scope that names no array can be reported in the user's own words.
    scopes_as_given: Vec<(ManagedPath, String)>,
}

impl MergeKeys {
    /// Parse `--merge-key` specs. Each spec is `FIELD` / `f1,f2` (global candidates)
    /// or `PATH=FIELD` / `PATH=f1,f2` (scoped to the array at `PATH`). `PATH` is the
    /// array's full path from the document root and each field a path from the
    /// record, both with their segments joined by `sep`, the format's
    /// [`FormatKind::path_sep`](crate::format::FormatKind::path_sep). Segments are
    /// trimmed, and an empty field in a list is skipped. A segment can be quoted (see
    /// [`path_spec`]), and nothing inside the quotes splits or is trimmed.
    ///
    /// A spec that names no field, or whose `PATH` is empty, or with an empty segment
    /// or a malformed quoted one in either, is refused with the reason, for the caller
    /// to report as a usage error: ignoring it, or reading an empty `PATH` as no scope,
    /// would apply a key the user did not ask for, or none, without a word.
    pub(crate) fn parse(specs: &[String], sep: &str) -> Result<MergeKeys, String> {
        let mut mk = MergeKeys::default();
        for spec in specs {
            let refused = |reason| format!("{spec:?} {reason}");
            let (scope, mut rest) = match scope_end(spec, sep).map_err(refused)? {
                Some(end) => (Some(spec[..end].trim()), &spec[end + 1..]),
                None => (None, spec.as_str()),
            };
            let mut fields: Vec<ManagedPath> = Vec::new();
            loop {
                let (field, after) = split_path(rest, sep, &[","], true).map_err(refused)?;
                match field {
                    Some(field) => fields.push(field),
                    None if rest[..rest.len() - after.len()].trim().is_empty() => {}
                    None => {
                        return Err(format!(
                            "{spec:?} has an empty key in its FIELD; {}",
                            quoting_hint(sep)
                        ))
                    }
                }
                let Some(next) = after.strip_prefix(',') else {
                    break;
                };
                rest = next;
            }
            if fields.is_empty() {
                return Err(format!("{spec:?} names no FIELD"));
            }
            let Some(scope) = scope else {
                mk.global.extend(fields);
                continue;
            };
            if scope.is_empty() {
                return Err(format!(
                    "{spec:?} has an empty PATH; give FIELD alone to key every array"
                ));
            }
            let (Some(path), _) = split_path(scope, sep, &[], true).map_err(refused)? else {
                return Err(format!(
                    "{spec:?} has an empty key in its PATH; {}",
                    quoting_hint(sep)
                ));
            };
            if !mk.scoped.contains_key(&path) {
                mk.scopes_as_given.push((path.clone(), scope.to_string()));
            }
            mk.scoped.entry(path).or_default().extend(fields);
        }
        Ok(mk)
    }

    /// The candidate key fields for an array at `path` (its full path from the
    /// reconcile root): the scoped rule whose path matches exactly, else `global`.
    pub(crate) fn candidates(&self, path: &ManagedPath) -> &[ManagedPath] {
        self.scoped
            .get(path)
            .map_or(self.global.as_slice(), Vec::as_slice)
    }

    /// The fields an array at `scope` is keyed by, or `None` when it is matched by
    /// whole value: keyed only when a candidate is configured for `scope` and
    /// `every_element_carries` one of those candidates. The one rule for when an
    /// array is keyed; which elements count is the caller's, and what carrying one
    /// means must follow [`arrays::key_of`], which takes the first one present.
    pub(crate) fn keyed_by(
        &self,
        scope: &ManagedPath,
        every_element_carries: impl FnOnce(&[ManagedPath]) -> bool,
    ) -> Option<&[ManagedPath]> {
        let keys = self.candidates(scope);
        (!keys.is_empty() && every_element_carries(keys)).then_some(keys)
    }

    /// Every candidate field, global and scoped, each as often as a spec names it.
    pub(crate) fn fields(&self) -> impl Iterator<Item = &ManagedPath> {
        self.global.iter().chain(self.scoped.values().flatten())
    }

    /// The `PATH` of the scoped spec for `scope`, as the user wrote it, or `None`
    /// when no scoped spec names `scope`.
    pub(crate) fn scope_as_given(&self, scope: &ManagedPath) -> Option<&str> {
        self.scopes_as_given
            .iter()
            .find(|(path, _)| path == scope)
            .map(|(_, given)| given.as_str())
    }

    /// A warning for each scoped `--merge-key` whose path names an array in none of
    /// `inputs`, so it applied to nothing -- most often a misspelt one. A scope
    /// anchors at the document root or at a record of a keyed array, so it counts as
    /// used if it names an array from the root or from a record of an array some merge
    /// key could match (one with candidate fields at its path); anything stricter would
    /// also need the merge's own choice of which arrays it keyed, and a scope whose
    /// array exists anywhere is not this mistake.
    pub(crate) fn unused_scopes<'a, L: Leaf + 'a>(
        &self,
        inputs: impl Iterator<Item = &'a Node<L>>,
    ) -> Vec<Warning<L>> {
        if self.scopes_as_given.is_empty() {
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
                Node::Array(elements) if !self.candidates(&path).is_empty() => {
                    for record in elements.iter().filter(|element| element.is_map()) {
                        anchors.push(record);
                        pending.push((record, ManagedPath::new()));
                    }
                }
                Node::Array(_) | Node::Leaf(_) => {}
            }
        }
        self.scopes_as_given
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
}

/// The keys `--keep` names, which the prune leaves alone with everything under them,
/// whatever BASE holds: a caller hands one to the app by dropping it from DESIRED and
/// naming it here. It protects a key from being removed, not from being overwritten.
/// Each is a full path from the document root. One that runs into an array names no
/// element there, so the prune leaves that whole array alone, and a warning says so.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeptKeys(Vec<ManagedPath>);

impl KeptKeys {
    /// Parse `--keep` values: each is a `PATH` as a `--merge-key` scope writes one,
    /// its keys joined by `sep` and quoted alike, but an unquoted one taken exactly as
    /// written. A scope's keys are trimmed, which here would name another key without
    /// a word, and let the prune delete the one meant.
    ///
    /// An empty path, an empty key that is not quoted or a malformed quoted one is
    /// refused with the reason, for the caller to report as a usage error.
    pub(crate) fn parse(paths: &[String], sep: &str) -> Result<KeptKeys, String> {
        paths
            .iter()
            .map(|given| {
                if given.is_empty() {
                    return Err("the PATH is empty; --no-prune keeps every key".to_string());
                }
                match split_path(given, sep, &[], false) {
                    Ok((Some(path), _)) => Ok(path),
                    Ok((None, _)) => {
                        Err(format!("{given:?} has an empty key; {}", quoting_hint(sep)))
                    }
                    Err(reason) => Err(format!("{given:?} {reason}")),
                }
            })
            .collect::<Result<_, _>>()
            .map(KeptKeys)
    }

    /// Whether `path` is one of these keys or lies under one.
    fn covers(&self, path: &ManagedPath) -> bool {
        self.0.iter().any(|kept| path.starts_with(kept))
    }

    /// Whether one of these keys lies below `path`, so that an array there stops it.
    fn run_into(&self, path: &ManagedPath) -> bool {
        self.0
            .iter()
            .any(|kept| kept.len() > path.len() && kept.starts_with(path))
    }

    /// Each of these keys that runs into an array of BASE's, once, with the path of
    /// that array.
    fn stopped_at_arrays<L: Leaf>(&self, base: &Node<L>) -> Vec<(ManagedPath, ManagedPath)> {
        let mut stopped = Vec::new();
        for kept in &self.0 {
            let array = (1..kept.len())
                .map(|n| kept.prefix(n))
                .find(|path| matches!(base.get_path(path), Some(Node::Array(_))));
            if let Some(array) = array {
                if !stopped.iter().any(|(known, _)| known == kept) {
                    stopped.push((kept.clone(), array));
                }
            }
        }
        stopped
    }
}

/// Options controlling reconciliation.
#[derive(Clone)]
pub struct Options {
    /// Prune keys, array elements and keyed records dropped from DESIRED (requires
    /// BASE). When false, only merge.
    pub prune: bool,
    /// Keys the prune leaves alone.
    pub kept_keys: KeptKeys,
    /// Fields that identify object-array elements for keyed matching.
    pub merge_keys: MergeKeys,
}

/// The CLI's defaults: prune, no merge keys.
impl Default for Options {
    fn default() -> Self {
        Options {
            prune: true,
            kept_keys: KeptKeys::default(),
            merge_keys: MergeKeys::default(),
        }
    }
}

impl Options {
    /// These options for the array at `path` and all it holds. A kept array loses no
    /// element, nor does one a kept key runs into, and no kept key reaches inside
    /// one: a record's keys are paths of its own, so one that spells a kept key is
    /// another key.
    fn within_array(&self, path: &ManagedPath) -> Cow<'_, Options> {
        if self.kept_keys.0.is_empty() {
            return Cow::Borrowed(self);
        }
        Cow::Owned(Options {
            prune: self.prune && !self.kept_keys.covers(path) && !self.kept_keys.run_into(path),
            kept_keys: KeptKeys::default(),
            merge_keys: self.merge_keys.clone(),
        })
    }
}

/// Reconcile DESIRED into a copy of TARGET, using BASE as the merge ancestor.
/// Returns the reconciled value plus any [`Warning`]s the run produced -- where the
/// array merge hit a contradictory reorder it had to resolve one way or the other,
/// and where an array held one identity twice so only the first occurrence could
/// survive. The result is still deterministic; the warnings let a caller surface
/// what was resolved or dropped rather than agreed or kept.
pub fn reconcile<L: Leaf>(
    target: &Node<L>,
    desired: &Node<L>,
    base: Option<&Node<L>>,
    opts: &Options,
) -> (Node<L>, Vec<Warning<L>>) {
    let (result, warnings, _) = reconcile_paired(target, desired, base, opts);
    (result, warnings)
}

/// [`reconcile`], with which records of the keyed arrays it made each of the result's
/// from, for what walks the result beside the inputs.
fn reconcile_paired<L: Leaf>(
    target: &Node<L>,
    desired: &Node<L>,
    base: Option<&Node<L>>,
    opts: &Options,
) -> (Node<L>, Vec<Warning<L>>, Pairing) {
    let mut result = match target {
        Node::Map(..) => copy_for_merge(target, desired),
        _ => Node::empty_map(),
    };

    // 1-3: prune leaves we managed before (present in BASE) but no longer do
    // (gone from DESIRED) -- but only where TARGET still holds the BASE value, or an
    // array as an earlier version left it, so a value the user/app changed by hand is
    // left alone, as is a key `--keep` names, or an array one runs into. A leaf where
    // DESIRED now holds an object is not gone: the merge replaces it, which keeps the
    // key's place.
    let pruned: Vec<ManagedPath> = match base {
        Some(base) if opts.prune => {
            // Decided before any deletion: no leaf path is a prefix of another, so
            // deleting one cannot change what `get_path` finds for the next.
            base.leaf_paths()
                .into_iter()
                .filter(|p| desired.get_path(p).is_none() && !opts.kept_keys.covers(p))
                .filter(|p| match base.get_path(p) {
                    Some(Node::Array(_)) => !opts.kept_keys.run_into(p),
                    _ => true,
                })
                .filter(|p| {
                    let (Some(held), Some(base)) = (result.get_path(p), base.get_path(p)) else {
                        return false;
                    };
                    let merge_keys = &opts.merge_keys;
                    held == base
                        || arrays::without_repeats(base, merge_keys, &mut p.clone()).as_ref()
                            == Some(held)
                })
                .collect()
        }
        _ => Vec::new(),
    };
    result.del_paths(&pruned);

    // 4: deep-merge DESIRED (DESIRED wins leaf conflicts). BASE is threaded
    // alongside so the three-way array merge can see it. Array warnings bubble up
    // as `deep_merge`'s return, gaining a path segment at each level, so a location
    // is built only for the (rare) warnings.
    let (array_warnings, pairing) = deep_merge(
        &mut result,
        target,
        desired,
        base,
        opts,
        &mut ManagedPath::new(),
    );

    // 5: collapse objects left empty by the prune, deepest first and a level at a
    // time so the collapse cascades. Only an object above a leaf the prune deleted
    // is collapsed, so an object the app had emptied is kept.
    if !pruned.is_empty() {
        let mut ancestors: Vec<ManagedPath> = Vec::new();
        for p in &pruned {
            for i in 1..p.len() {
                ancestors.push(p.prefix(i));
            }
        }
        ancestors.sort();
        ancestors.dedup();
        ancestors.sort_by_key(|p| std::cmp::Reverse(p.len()));
        for level in ancestors.chunk_by(|a, b| a.len() == b.len()) {
            let emptied: Vec<&ManagedPath> = level
                .iter()
                .filter(|anc| !desired.get_path(anc).is_some_and(Node::is_map))
                .filter(|anc| matches!(result.get_path(anc), Some(Node::Map(o)) if o.is_empty()))
                .collect();
            result.del_paths(emptied);
        }
    }

    let mut warnings = match base {
        Some(base) if opts.prune => kept_path_warnings(&result, target, desired, base, opts),
        _ => Vec::new(),
    };
    warnings.extend(array_warnings);
    (result, warnings, pairing)
}

/// A warning for each `--keep` path that ran into an array and so kept something in
/// it from the prune: where `result` differs from what the same run gives without
/// those paths.
fn kept_path_warnings<L: Leaf>(
    result: &Node<L>,
    target: &Node<L>,
    desired: &Node<L>,
    base: &Node<L>,
    opts: &Options,
) -> Vec<Warning<L>> {
    let stopped = opts.kept_keys.stopped_at_arrays(base);
    if stopped.is_empty() {
        return Vec::new();
    }
    let unstopped = Options {
        kept_keys: KeptKeys(
            opts.kept_keys
                .0
                .iter()
                .filter(|kept| !stopped.iter().any(|(path, _)| path == *kept))
                .cloned()
                .collect(),
        ),
        ..opts.clone()
    };
    let (pruned, _) = reconcile(target, desired, Some(base), &unstopped);
    stopped
        .into_iter()
        .filter(|(_, array)| result.get_path(array) != pruned.get_path(array))
        .map(|(kept, array)| Warning {
            path: array.iter().cloned().map(Step::Key).collect(),
            kind: WarningKind::KeptPathStopped {
                kept: kept.to_vec(),
            },
        })
        .collect()
}

impl<L: Leaf> Node<L> {
    /// Managed leaf paths: descend only through objects, so arrays and scalars are
    /// atomic leaves.
    pub(crate) fn leaf_paths(&self) -> Vec<ManagedPath> {
        let mut out = Vec::new();
        collect(self, &mut ManagedPath::new(), false, &mut out);
        out
    }

    /// The paths `--diff` compares: the managed leaf paths, and every empty object
    /// below the root. An empty object holds no leaf, so a `{}` added or removed
    /// would otherwise show nothing while `--check` reports the change. Prune
    /// keeps to [`Node::leaf_paths`], where a JSON `{}` is not a leaf.
    pub(crate) fn diff_paths(&self) -> Vec<ManagedPath> {
        let mut out = Vec::new();
        collect(self, &mut ManagedPath::new(), true, &mut out);
        out
    }

    /// Value at an object path, if present.
    pub(crate) fn get_path(&self, path: &[String]) -> Option<&Node<L>> {
        let mut cur = self;
        for key in path {
            cur = cur.as_map()?.get(key)?;
        }
        Some(cur)
    }

    /// Mutable value at an object path, if present.
    fn get_path_mut(&mut self, path: &[String]) -> Option<&mut Node<L>> {
        let mut cur = self;
        for key in path {
            cur = cur.as_map_mut()?.get_mut(key)?;
        }
        Some(cur)
    }

    /// Delete the values at object paths, preserving the order of the surviving
    /// keys; a path that is empty or not present is skipped. Each map drops all of
    /// its deleted keys in one pass: removing them one at a time shifts every key
    /// after each one, which is quadratic in a map that loses many.
    fn del_paths<'a>(&mut self, paths: impl IntoIterator<Item = &'a ManagedPath>) {
        let mut deleted_by_parent: HashMap<&[String], HashSet<&str>> = HashMap::new();
        for path in paths {
            if let Some((key, parent)) = path.split_last() {
                deleted_by_parent.entry(parent).or_default().insert(key);
            }
        }
        for (parent, deleted) in deleted_by_parent {
            if let Some(map) = self.get_path_mut(parent).and_then(Node::as_map_mut) {
                map.retain(|key, _| !deleted.contains(key.as_str()));
            }
        }
    }
}

/// Recurse into `v`, pushing the path of every leaf (non-map node) into `out`, and
/// of every empty object below the root when `empty_objects_are_leaves`.
fn collect<L: Leaf>(
    v: &Node<L>,
    prefix: &mut ManagedPath,
    empty_objects_are_leaves: bool,
    out: &mut Vec<ManagedPath>,
) {
    match v {
        Node::Map(map) if empty_objects_are_leaves && map.is_empty() && !prefix.is_empty() => {
            out.push(prefix.clone());
        }
        Node::Map(map) => {
            for (k, val) in map {
                prefix.push(k.clone());
                collect(val, prefix, empty_objects_are_leaves, out);
                prefix.pop();
            }
        }
        _ => out.push(prefix.clone()),
    }
}

/// Deep-merge `desired` into `result`, with `base` as the merge ancestor at the
/// same path, for the three-way array merge. Objects always merge recursively,
/// and two arrays merge three-way; every other case -- scalars, type changes,
/// array-vs-non-array -- is replaced wholesale by `desired`.
///
/// `target` is the TARGET value at the same path; `result` starts as its
/// [`copy_for_merge`], so two arrays are combined from `target`'s elements.
///
/// Returns any [`Warning`]s found, each with a path *relative to* `result`. Callers
/// prepend their own key as the warnings bubble up, so a location is built only for
/// the (rare) warnings, never for clean subtrees. Beside them, which records the merge
/// paired below `result`.
///
/// `path` is this node's full object-key path from the reconcile root (the Map arm
/// pushes each key as it descends, and pops after); the array engine uses it to
/// resolve per-path merge keys.
fn deep_merge<L: Leaf>(
    result: &mut Node<L>,
    target: &Node<L>,
    desired: &Node<L>,
    base: Option<&Node<L>>,
    opts: &Options,
    path: &mut ManagedPath,
) -> (Vec<Warning<L>>, Pairing) {
    match desired {
        Node::Map(d) => {
            if let Node::Map(t) = result {
                let (mut warnings, mut pairing) = (Vec::new(), Pairing::default());
                for (k, dv) in d {
                    let bv = base.and_then(|b| b.as_map()).and_then(|bm| bm.get(k));
                    if let Some(rv) = t.get_mut(k) {
                        let tv = target
                            .as_map()
                            .and_then(|tm| tm.get(k))
                            .expect("a pruned copy holds only keys TARGET holds");
                        path.push(k.clone());
                        let (sub, below) = deep_merge(rv, tv, dv, bv, opts, path);
                        path.pop();
                        pairing.insert(k, below);
                        for mut c in sub {
                            c.path.prepend(Step::Key(k.clone()));
                            warnings.push(c);
                        }
                    } else {
                        t.insert(k.clone(), dv.clone());
                    }
                }
                return (warnings, pairing);
            }
        }
        Node::Array(d) => {
            if let (Node::Array(_), Node::Array(t)) = (&*result, target) {
                let (combined, warnings, pairing) =
                    arrays::combine(t, d, base, &opts.within_array(path), path);
                *result = Node::Array(combined);
                // Warnings arrive with paths relative to this array (empty for the
                // array itself, a `[field=value]` selector + subpath for one nested
                // in a keyed record); the Map arm above prepends this array's own
                // key as they bubble further up.
                return (warnings, pairing);
            }
        }
        _ => {}
    }
    // Only overwrite when the value actually differs. Two values can be equal and
    // still spelled differently -- a JSON `2.5` and `2.50` are one number -- and
    // replacing one with the other would rewrite the file for no change the diff
    // can show, so `--diff` and `--check` would disagree.
    if result != desired {
        *result = desired.clone();
    }
    (Vec::new(), Pairing::default())
}

/// TARGET as the merge starts from it: a copy, except that a TARGET array DESIRED
/// also holds as an array at the same path is left empty. [`deep_merge`] combines
/// that array from TARGET's own and replaces the empty one, so a copy of it would
/// only hold a second TARGET array while the combined one is built.
fn copy_for_merge<L: Leaf>(target: &Node<L>, desired: &Node<L>) -> Node<L> {
    match (target, desired) {
        (Node::Map(t), Node::Map(d)) => Node::Map(
            t.iter()
                .map(|(k, tv)| {
                    let copy = match d.get(k) {
                        Some(dv) => copy_for_merge(tv, dv),
                        None => tv.clone(),
                    };
                    (k.clone(), copy)
                })
                .collect(),
        ),
        (Node::Array(_), Node::Array(_)) => Node::Array(Vec::new()),
        _ => target.clone(),
    }
}

#[cfg(test)]
mod tests;
