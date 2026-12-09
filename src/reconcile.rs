//! Pure three-way reconcile algorithm -- no I/O.
//!
//! TARGET (the live file), DESIRED (the managed subset), BASE (the snapshot of
//! what we applied last time). Arrays and scalars are atomic leaves, so a list
//! is reconciled and pruned as a whole, never element-by-element.

use crate::value::{Leaf, Node};
use crate::warning::{Step, Warning, WarningKind};
use std::collections::{HashMap, HashSet};

mod arrays;
pub(crate) mod collapse;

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
    /// Candidate key fields applied to any keyable object-array.
    global: Vec<String>,
    /// Per-path overrides: the array's full object-key path (from the reconcile
    /// root) -> candidate fields. Arrays are atomic in this path model, so a path
    /// addresses within one array-free subtree; a matched keyed record is its own
    /// subtree, so a scope anchors at the document root or the nearest such record.
    scoped: HashMap<ManagedPath, Vec<String>>,
    /// Each scope's path beside its `PATH` as the user wrote it, in the order given,
    /// so a scope that names no array can be reported in the user's own words.
    scopes_as_given: Vec<(ManagedPath, String)>,
}

impl MergeKeys {
    /// Parse `--merge-key` specs. Each spec is `FIELD` / `f1,f2` (global candidates)
    /// or `PATH=FIELD` / `PATH=f1,f2` (scoped to the array at `PATH`). `PATH` is the
    /// array's full path from the document root, its segments joined by `sep`, the
    /// format's [`FormatKind::path_sep`](crate::format::FormatKind::path_sep).
    /// Fields and segments are trimmed, and an empty field in a list is skipped.
    ///
    /// A spec that names no field, or whose `PATH` is empty or has an empty
    /// segment, is refused with the reason, for the caller to report as a usage
    /// error: ignoring it, or reading an empty `PATH` as no scope, would apply a key
    /// the user did not ask for, or none, without a word.
    pub(crate) fn parse(specs: &[String], sep: &str) -> Result<MergeKeys, String> {
        let mut mk = MergeKeys::default();
        for spec in specs {
            let (scope, fields) = match spec.split_once('=') {
                Some((k, f)) => (Some(k.trim()), f),
                None => (None, spec.as_str()),
            };
            let fields: Vec<String> = fields
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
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
            let path: ManagedPath = scope.split(sep).map(|k| k.trim().to_string()).collect();
            if path.iter().any(String::is_empty) {
                return Err(format!(
                    "{spec:?} has an empty key in its PATH, which a scope cannot name"
                ));
            }
            if !mk.scoped.contains_key(&path) {
                mk.scopes_as_given.push((path.clone(), scope.to_string()));
            }
            mk.scoped.entry(path).or_default().extend(fields);
        }
        Ok(mk)
    }

    /// The candidate key fields for an array at `path` (its full path from the
    /// reconcile root): the scoped rule whose path matches exactly, else `global`.
    fn candidates(&self, path: &ManagedPath) -> &[String] {
        self.scoped
            .get(path)
            .map_or(self.global.as_slice(), Vec::as_slice)
    }

    /// The fields an array at `scope` is keyed by, or `None` when it is matched by
    /// whole value: keyed only when a candidate is configured for `scope` and
    /// `every_element_carries` one of those candidates. The one rule for when an
    /// array is keyed; which elements count is the caller's, and what carrying one
    /// means must follow [`arrays::key_of`], which takes the first one present.
    fn keyed_by(
        &self,
        scope: &ManagedPath,
        every_element_carries: impl FnOnce(&[String]) -> bool,
    ) -> Option<&[String]> {
        let keys = self.candidates(scope);
        (!keys.is_empty() && every_element_carries(keys)).then_some(keys)
    }

    /// A warning for each scoped `--merge-key` whose path names an array in none of
    /// `inputs`, so it applied to nothing -- most often a key copied from a warning
    /// in its quoted form. A scope anchors at the document root or at a record of a
    /// keyed array, so it counts as used if it names an array from the root or from
    /// a record of an array some merge key could match (one with candidate fields at
    /// its path); anything stricter would also need the merge's own choice of which
    /// arrays it keyed, and a scope whose array exists anywhere is not this mistake.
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

/// Options controlling reconciliation.
pub struct Options {
    /// Prune keys, array elements and keyed records dropped from DESIRED (requires
    /// BASE). When false, only merge.
    pub prune: bool,
    /// Fields that identify object-array elements for keyed matching.
    pub merge_keys: MergeKeys,
}

/// The CLI's defaults: prune, no merge keys.
impl Default for Options {
    fn default() -> Self {
        Options {
            prune: true,
            merge_keys: MergeKeys::default(),
        }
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
    let mut result = match target {
        Node::Map(..) => copy_for_merge(target, desired),
        _ => Node::empty_map(),
    };

    // 1-3: prune leaves we managed before (present in BASE) but no longer do
    // (gone from DESIRED) -- but only where TARGET still holds the BASE value, so
    // a value the user/app changed by hand is left alone.
    let pruned: Vec<ManagedPath> = match base {
        Some(base) if opts.prune => {
            let desired_leaves: HashSet<ManagedPath> = desired.leaf_paths().into_iter().collect();
            // Decided before any deletion: no leaf path is a prefix of another, so
            // deleting one cannot change what `get_path` finds for the next.
            base.leaf_paths()
                .into_iter()
                .filter(|p| !desired_leaves.contains(p) && result.get_path(p) == base.get_path(p))
                .collect()
        }
        _ => Vec::new(),
    };
    result.del_paths(&pruned);

    // 4: deep-merge DESIRED (DESIRED wins leaf conflicts). BASE is threaded
    // alongside so the three-way array merge can see it. Array warnings bubble up
    // as `deep_merge`'s return, gaining a path segment at each level, so a location
    // is built only for the (rare) warnings.
    let warnings = deep_merge(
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

    (result, warnings)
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
/// the (rare) warnings, never for clean subtrees.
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
) -> Vec<Warning<L>> {
    match desired {
        Node::Map(d) => {
            if let Node::Map(t) = result {
                let mut warnings = Vec::new();
                for (k, dv) in d {
                    let bv = base.and_then(|b| b.as_map()).and_then(|bm| bm.get(k));
                    if let Some(rv) = t.get_mut(k) {
                        let tv = target
                            .as_map()
                            .and_then(|tm| tm.get(k))
                            .expect("a pruned copy holds only keys TARGET holds");
                        path.push(k.clone());
                        let sub = deep_merge(rv, tv, dv, bv, opts, path);
                        path.pop();
                        for mut c in sub {
                            c.path.prepend(Step::Key(k.clone()));
                            warnings.push(c);
                        }
                    } else {
                        t.insert(k.clone(), dv.clone());
                    }
                }
                return warnings;
            }
        }
        Node::Array(d) => {
            if let (Node::Array(_), Node::Array(t)) = (&*result, target) {
                let (combined, warnings) = arrays::combine(t, d, base, opts, path);
                *result = Node::Array(combined);
                // Warnings arrive with paths relative to this array (empty for the
                // array itself, a `[field=value]` selector + subpath for one nested
                // in a keyed record); the Map arm above prepends this array's own
                // key as they bubble further up.
                return warnings;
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
    Vec::new()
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
mod tests {
    use super::*;
    use crate::format::json::JsonLeaf;
    use crate::format::Json;
    use crate::test_support::within_a_minute;
    use crate::warning::WarningKind;
    use json_syntax::{Parse, Print};
    use serde_json::{json, Value};

    /// JSON value to `Node`, so the tests can keep expressing inputs and
    /// expectations as readable `json!(...)` literals. Routed through the codec's
    /// own value type by text, which is also what the engine sees at runtime.
    fn n(v: Value) -> Node<JsonLeaf> {
        let text = v.to_string();
        Json::decode(&json_syntax::Value::parse_str(&text).unwrap().0)
    }

    /// `Node` to JSON value, for comparing results against `json!(...)`.
    fn j(node: &Node<JsonLeaf>) -> Value {
        serde_json::from_str(&Json::encode(node).compact_print().to_string()).unwrap()
    }

    /// The default options with the global merge-key candidates set.
    fn options(global_keys: &[&str]) -> Options {
        Options {
            merge_keys: MergeKeys {
                global: global_keys.iter().map(ToString::to_string).collect(),
                scoped: HashMap::new(),
                ..MergeKeys::default()
            },
            ..Options::default()
        }
    }

    /// Reconcile JSON fixtures, returning the result as JSON and the warnings.
    fn reconciled_with(
        t: Value,
        d: Value,
        b: Option<Value>,
        opts: &Options,
    ) -> (Value, Vec<Warning<JsonLeaf>>) {
        let (result, warnings) = reconcile(&n(t), &n(d), b.map(n).as_ref(), opts);
        (j(&result), warnings)
    }

    fn reconciled(t: Value, d: Value, b: Option<Value>, prune: bool) -> Value {
        let opts = Options {
            prune,
            ..options(&[])
        };
        reconciled_with(t, d, b, &opts).0
    }

    fn reconciled_arrays(t: Value, d: Value) -> Value {
        reconciled_arrays_base(t, d, None)
    }

    fn reconciled_arrays_base(t: Value, d: Value, b: Option<Value>) -> Value {
        reconciled_with(t, d, b, &options(&[])).0
    }

    fn reconciled_keyed(
        target: Value,
        desired: Value,
        base: Option<Value>,
        global_keys: &[&str],
    ) -> Value {
        reconciled_with(target, desired, base, &options(global_keys)).0
    }

    #[test]
    fn keyed_merges_matched_record_fields() {
        // DESIRED bumps replicas; TARGET has an app-added `status` -> one `web`
        // with both, not two entries.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web", "replicas": 2, "status": "up"}]}),
                json!({"s": [{"name": "web", "replicas": 3}]}),
                Some(json!({"s": [{"name": "web", "replicas": 2}]})),
                &["name"],
            ),
            json!({"s": [{"name": "web", "replicas": 3, "status": "up"}]})
        );
    }

    #[test]
    fn keyed_keeps_app_added_and_prunes_dropped() {
        // BASE [web, db]; DESIRED drops db; TARGET added `cache` -> web kept, db
        // pruned (dropped & unchanged), cache preserved.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web"}, {"name": "db"}, {"name": "cache"}]}),
                json!({"s": [{"name": "web"}]}),
                Some(json!({"s": [{"name": "web"}, {"name": "db"}]})),
                &["name"],
            ),
            json!({"s": [{"name": "web"}, {"name": "cache"}]})
        );
    }

    #[test]
    fn keyed_keeps_a_dropped_record_the_app_edited() {
        // A record is pruned as one value, only while TARGET still holds what BASE
        // did (SPEC 6); here the app bumped `v`, so `db` is kept whole.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web"}, {"name": "db", "v": 5}]}),
                json!({"s": [{"name": "web"}]}),
                Some(json!({"s": [{"name": "web"}, {"name": "db", "v": 1}]})),
                &["name"],
            ),
            json!({"s": [{"name": "web"}, {"name": "db", "v": 5}]})
        );
    }

    #[test]
    fn a_repeated_merge_key_is_pruned_by_its_first_record() {
        // An input holding one key twice is read by its first record, as the merge
        // is: TARGET's first copy decides whether the app edited the record (a later
        // copy collapses either way), and BASE's first copy is what the previous run
        // applied.
        let prune = |target: Value, base: Value| {
            reconciled_keyed(
                json!({"s": target}),
                json!({"s": []}),
                Some(json!({"s": base})),
                &["id"],
            )
        };
        let v = |v: u32| json!({"id": 1, "v": v});
        assert_eq!(prune(json!([v(1), v(9)]), json!([v(1)])), json!({"s": []}));
        assert_eq!(
            prune(json!([v(9), v(1)]), json!([v(1)])),
            json!({"s": [v(9)]})
        );
        assert_eq!(prune(json!([v(1)]), json!([v(1), v(2)])), json!({"s": []}));
        assert_eq!(
            prune(json!([v(2)]), json!([v(1), v(2)])),
            json!({"s": [v(2)]})
        );
    }

    #[test]
    fn keyed_candidate_falls_through_to_second_field() {
        // `name` absent -> match by `id`.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"id": "a", "v": 1}]}),
                json!({"s": [{"id": "a", "v": 2}]}),
                None,
                &["name", "id"],
            ),
            json!({"s": [{"id": "a", "v": 2}]})
        );
    }

    #[test]
    fn keyed_inserts_desired_only_record() {
        // A keyed record present only in DESIRED is inserted.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web"}]}),
                json!({"s": [{"name": "web"}, {"name": "api"}]}),
                None,
                &["name"],
            ),
            json!({"s": [{"name": "web"}, {"name": "api"}]})
        );
    }

    #[test]
    fn keyed_does_not_resurrect_a_record_the_user_removed() {
        // BASE and DESIRED both hold `db`; the user deleted it from TARGET. A
        // managed record the user removed stays removed.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web"}]}),
                json!({"s": [{"name": "web"}, {"name": "db"}]}),
                Some(json!({"s": [{"name": "web"}, {"name": "db"}]})),
                &["name"],
            ),
            json!({"s": [{"name": "web"}]})
        );
    }

    #[test]
    fn keyed_falls_back_to_value_when_not_all_keyed() {
        // A DESIRED element lacks the key -> value-equality for the whole array.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "a"}]}),
                json!({"s": [{"other": "b"}]}),
                None,
                &["name"],
            ),
            json!({"s": [{"name": "a"}, {"other": "b"}]})
        );
    }

    #[test]
    fn keyed_scoped_applies_only_to_its_path() {
        // The `servers` array (at the document root) is scoped to key by `name`.
        let opts = Options {
            merge_keys: MergeKeys {
                global: Vec::new(),
                scoped: HashMap::from([(keys(&["servers"]), vec!["name".to_string()])]),
                ..MergeKeys::default()
            },
            ..Options::default()
        };
        let (out, _) = reconciled_with(
            json!({"servers": [{"name": "web", "up": true}]}),
            json!({"servers": [{"name": "web", "port": 80}]}),
            Some(json!({"servers": [{"name": "web"}]})),
            &opts,
        );
        assert_eq!(
            out,
            json!({"servers": [{"name": "web", "up": true, "port": 80}]})
        );
    }

    #[test]
    fn scoped_path_disambiguates_same_named_arrays_by_depth() {
        // `items` at the root and under `a`. Only `a.items` is keyed (by `id`), so
        // its record merges in place; the root `items` is value-matched, so the
        // changed record reads as delete+insert (two entries).
        let opts = Options {
            merge_keys: MergeKeys {
                global: Vec::new(),
                scoped: HashMap::from([(keys(&["a", "items"]), vec!["id".to_string()])]),
                ..MergeKeys::default()
            },
            ..Options::default()
        };
        let (out, _) = reconciled_with(
            json!({"items": [{"id": 1, "x": "old"}], "a": {"items": [{"id": 1, "x": "old"}]}}),
            json!({"items": [{"id": 1, "x": "new"}], "a": {"items": [{"id": 1, "x": "new"}]}}),
            None,
            &opts,
        );
        assert_eq!(
            out,
            json!({
                "items": [{"id": 1, "x": "old"}, {"id": 1, "x": "new"}],
                "a": {"items": [{"id": 1, "x": "new"}]}
            })
        );
    }

    #[test]
    fn no_base_deep_merges() {
        assert_eq!(
            reconciled(
                json!({"a":1,"b":{"x":1}}),
                json!({"b":{"y":2},"a":9}),
                None,
                true
            ),
            json!({"a":9,"b":{"x":1,"y":2}})
        );
    }

    #[test]
    fn desired_wins_leaf_conflicts() {
        assert_eq!(
            reconciled(json!({"a":1}), json!({"a":2}), Some(json!({})), true),
            json!({"a":2})
        );
    }

    #[test]
    fn target_only_keys_preserved() {
        assert_eq!(
            reconciled(json!({"app":true}), json!({"a":1}), Some(json!({})), true),
            json!({"app":true,"a":1})
        );
    }

    #[test]
    fn prune_dropped_leaf() {
        assert_eq!(
            reconciled(
                json!({"a":{"b":1,"c":2,"d":3}}),
                json!({"a":{"b":1}}),
                Some(json!({"a":{"b":1,"c":2}})),
                true
            ),
            json!({"a":{"b":1,"d":3}})
        );
    }

    #[test]
    fn prune_empties_parent() {
        assert_eq!(
            reconciled(
                json!({"x":{"y":1},"z":2}),
                json!({}),
                Some(json!({"x":{"y":1}})),
                true
            ),
            json!({"z":2})
        );
    }

    #[test]
    fn keep_user_edited_scalar() {
        assert_eq!(
            reconciled(json!({"a":5}), json!({}), Some(json!({"a":1})), true),
            json!({"a":5})
        );
    }

    #[test]
    fn prune_dropped_list() {
        assert_eq!(
            reconciled(
                json!({"a":[1,2],"z":9}),
                json!({}),
                Some(json!({"a":[1,2]})),
                true
            ),
            json!({"z":9})
        );
    }

    #[test]
    fn prune_list_empties_parent() {
        assert_eq!(
            reconciled(
                json!({"x":{"y":[1,2]},"z":2}),
                json!({}),
                Some(json!({"x":{"y":[1,2]}})),
                true
            ),
            json!({"z":2})
        );
    }

    #[test]
    fn prune_keeps_an_object_the_app_already_emptied() {
        assert_eq!(
            reconciled(
                json!({"a":{},"app":true}),
                json!({}),
                Some(json!({"a":{"b":1}})),
                true
            ),
            json!({"a":{},"app":true})
        );
    }

    #[test]
    fn prune_collapse_cascades_only_through_what_it_emptied() {
        assert_eq!(
            reconciled(
                json!({"p":{"c":{"x":1},"d":{}},"q":{"r":{"s":1}},"app":true}),
                json!({}),
                Some(json!({"p":{"c":{"x":1},"d":{"y":1}},"q":{"r":{"s":1}}})),
                true
            ),
            json!({"p":{"d":{}},"app":true})
        );
    }

    #[test]
    fn prune_keeps_an_object_desired_declares_empty() {
        assert_eq!(
            reconciled(
                json!({"a":{"b":1},"app":true}),
                json!({"a":{}}),
                Some(json!({"a":{"b":1}})),
                true
            ),
            json!({"a":{},"app":true})
        );
    }

    #[test]
    fn prune_keeps_a_nested_object_desired_declares_empty() {
        assert_eq!(
            reconciled(
                json!({"a":{"b":{"c":1},"d":{"e":2}},"app":true}),
                json!({"a":{"b":{}}}),
                Some(json!({"a":{"b":{"c":1},"d":{"e":2}}})),
                true
            ),
            json!({"a":{"b":{}},"app":true})
        );
    }

    #[test]
    fn prune_keeps_an_object_a_keyed_record_declares_empty() {
        assert_eq!(
            reconciled_keyed(
                json!({"s":[{"name":"w","cfg":{"x":1}}]}),
                json!({"s":[{"name":"w","cfg":{}}]}),
                Some(json!({"s":[{"name":"w","cfg":{"x":1}}]})),
                &["name"],
            ),
            json!({"s":[{"name":"w","cfg":{}}]})
        );
    }

    #[test]
    fn prune_keeps_an_object_the_app_emptied_in_a_keyed_record() {
        assert_eq!(
            reconciled_keyed(
                json!({"s":[{"name":"w","cfg":{}}]}),
                json!({"s":[{"name":"w"}]}),
                Some(json!({"s":[{"name":"w","cfg":{"x":1}}]})),
                &["name"],
            ),
            json!({"s":[{"name":"w","cfg":{}}]})
        );
    }

    #[test]
    fn keep_user_edited_list() {
        assert_eq!(
            reconciled(
                json!({"a":[1,2,3]}),
                json!({}),
                Some(json!({"a":[1,2]})),
                true
            ),
            json!({"a":[1,2,3]})
        );
    }

    #[test]
    fn no_prune_flag_keeps_dropped() {
        assert_eq!(
            reconciled(
                json!({"a":1,"b":2}),
                json!({"a":1}),
                Some(json!({"a":1,"b":2})),
                false
            ),
            json!({"a":1,"b":2})
        );
    }

    #[test]
    fn no_prune_keeps_array_elements_dropped_from_desired() {
        let opts = Options {
            prune: false,
            ..options(&[])
        };
        let (result, warnings) = reconciled_with(
            json!({"a":[1,2,3]}),
            json!({"a":[1,3,4]}),
            Some(json!({"a":[1,2,3]})),
            &opts,
        );
        assert_eq!(result, json!({"a":[1,2,3,4]}));
        assert!(warnings.is_empty());
    }

    #[test]
    fn no_prune_keeps_keyed_records_dropped_from_desired() {
        let opts = Options {
            prune: false,
            ..options(&["name"])
        };
        let (result, warnings) = reconciled_with(
            json!({"s":[{"name":"a","x":1},{"name":"b","x":2}]}),
            json!({"s":[{"name":"b"}]}),
            Some(json!({"s":[{"name":"a","x":1},{"name":"b","x":2}]})),
            &opts,
        );
        assert_eq!(result, json!({"s":[{"name":"a","x":1},{"name":"b","x":2}]}));
        assert!(warnings.is_empty());
    }

    #[test]
    fn null_is_a_value_not_a_delete() {
        assert_eq!(
            reconciled(json!({"a":1}), json!({"a":null}), Some(json!({})), true),
            json!({"a":null})
        );
    }

    #[test]
    fn three_way_example_from_spec() {
        assert_eq!(
            reconciled(
                json!({"a":1,"b":5,"appOnly":true}),
                json!({"c":3}),
                Some(json!({"a":1,"b":2})),
                true
            ),
            json!({"b":5,"appOnly":true,"c":3})
        );
    }

    #[test]
    fn deeply_nested_merge() {
        assert_eq!(
            reconciled(
                json!({"a":{"b":{"c":{"d":1,"keep":9}}}}),
                json!({"a":{"b":{"c":{"d":2}}}}),
                Some(json!({})),
                true
            ),
            json!({"a":{"b":{"c":{"d":2,"keep":9}}}})
        );
    }

    #[test]
    fn object_replaces_scalar_on_type_change() {
        assert_eq!(
            reconciled(json!({"a":1}), json!({"a":{"x":2}}), Some(json!({})), true),
            json!({"a":{"x":2}})
        );
    }

    #[test]
    fn scalar_replaces_object_on_type_change() {
        assert_eq!(
            reconciled(json!({"a":{"x":2}}), json!({"a":7}), Some(json!({})), true),
            json!({"a":7})
        );
    }

    #[test]
    fn non_object_target_coerced_to_empty() {
        assert_eq!(
            reconciled(json!([1, 2, 3]), json!({"a":1}), None, true),
            json!({"a":1})
        );
    }

    #[test]
    fn copy_for_merge_leaves_out_only_arrays_both_sides_hold() {
        let target = n(json!({
            "both": [1],
            "vs_map": [2],
            "vs_scalar": [3],
            "target_only": [4],
            "m": {"both": [5], "kept": 6},
        }));
        let desired = n(json!({
            "both": [9],
            "vs_map": {"x": 1},
            "vs_scalar": 1,
            "m": {"both": [9]},
        }));
        assert_eq!(
            j(&copy_for_merge(&target, &desired)),
            json!({
                "both": [],
                "vs_map": [2],
                "vs_scalar": [3],
                "target_only": [4],
                "m": {"both": [], "kept": 6},
            })
        );
    }

    #[test]
    fn empty_desired_no_base_is_noop() {
        assert_eq!(
            reconciled(json!({"a":1,"b":[2]}), json!({}), None, true),
            json!({"a":1,"b":[2]})
        );
    }

    #[test]
    fn prune_only_when_target_matches_base() {
        // c matches base -> pruned; d was user-changed -> kept.
        assert_eq!(
            reconciled(
                json!({"c":2,"d":9}),
                json!({}),
                Some(json!({"c":2,"d":2})),
                true
            ),
            json!({"d":9})
        );
    }

    // ----- arrays -----

    #[test]
    fn array_merge_recurses_into_nested_objects() {
        assert_eq!(
            reconciled_arrays(json!({"o":{"a":[1,2]}}), json!({"o":{"a":[2,3]}})),
            json!({"o":{"a":[1,2,3]}})
        );
    }

    // ----- three-way membership merge -----

    #[test]
    fn merge_prunes_base_element_dropped_from_desired() {
        // The headline gap: BASE had [a,b], DESIRED drops to [a], TARGET still
        // holds both unchanged -> b is pruned (set would keep it).
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x","y"]}),
                json!({"a":["x"]}),
                Some(json!({"a":["x","y"]}))
            ),
            json!({"a":["x"]})
        );
    }

    #[test]
    fn merge_keeps_unmanaged_target_element() {
        // "z" is in TARGET but never in BASE/DESIRED (app/user wrote it) -> kept.
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x","z"]}),
                json!({"a":["x"]}),
                Some(json!({"a":["x"]}))
            ),
            json!({"a":["x","z"]})
        );
    }

    #[test]
    fn merge_appends_desired_insertion() {
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x"]}),
                json!({"a":["x","y"]}),
                Some(json!({"a":["x"]}))
            ),
            json!({"a":["x","y"]})
        );
    }

    #[test]
    fn merge_respects_user_deletion_of_base_element() {
        // BASE [x,y], the user deleted y from TARGET; DESIRED still lists it,
        // but a user-removed managed element stays removed.
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x"]}),
                json!({"a":["x","y"]}),
                Some(json!({"a":["x","y"]}))
            ),
            json!({"a":["x"]})
        );
    }

    #[test]
    fn merge_without_base_is_union() {
        // No BASE -> every element is an insertion -> a plain union.
        assert_eq!(
            reconciled_arrays_base(json!({"a":[1, 2, 3]}), json!({"a":[3, 2, 4]}), None),
            json!({"a":[1, 2, 3, 4]})
        );
    }

    #[test]
    fn merge_without_base_places_a_desired_insertion_where_desired_does() {
        // Not appended: the merge keeps the order of each pair a branch holds, so
        // `3` stays ahead of `1` and `2`.
        assert_eq!(
            reconciled_arrays_base(json!({"a":[1, 2]}), json!({"a":[3, 1, 2]}), None),
            json!({"a":[3, 1, 2]})
        );
    }

    #[test]
    fn merge_is_idempotent_on_a_settled_list() {
        // TARGET already equals DESIRED with BASE matching -> no change.
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x","y"]}),
                json!({"a":["x","y"]}),
                Some(json!({"a":["x","y"]}))
            ),
            json!({"a":["x","y"]})
        );
    }

    #[test]
    fn merge_combines_both_sides_changes() {
        // BASE [a,b,c]; DESIRED drops c and adds d; TARGET kept its own e and
        // dropped b. Result: a (kept), b pruned (DESIRED... no, TARGET removed
        // b -> stays gone), c pruned (DESIRED dropped), e kept (unmanaged), d
        // appended.
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["a","c","e"]}),
                json!({"a":["a","b","d"]}),
                Some(json!({"a":["a","b","c"]}))
            ),
            // a: in both, kept. c: BASE elem dropped from DESIRED -> pruned.
            // e: unmanaged TARGET elem -> kept. b: BASE elem the user removed
            // from TARGET -> stays removed. d: DESIRED insertion -> appended.
            json!({"a":["a","e","d"]})
        );
    }

    #[test]
    fn an_unkeyed_record_edited_on_both_sides_is_kept_twice() {
        // Matched by whole value, the app's edited `web` and DESIRED's are two
        // different elements, and BASE's is neither: both survive.
        assert_eq!(
            reconciled_arrays_base(
                json!({"s":[{"name":"web","replicas":2,"status":"up"}]}),
                json!({"s":[{"name":"web","replicas":3}]}),
                Some(json!({"s":[{"name":"web","replicas":2}]}))
            ),
            json!({"s":[{"name":"web","replicas":2,"status":"up"},{"name":"web","replicas":3}]})
        );
    }

    #[test]
    fn an_unkeyed_record_only_the_app_edited_is_kept_once() {
        // DESIRED still holds BASE's `web`, which the app replaced with its edit, so
        // that is a deletion on TARGET's side and stays deleted.
        assert_eq!(
            reconciled_arrays_base(
                json!({"s":[{"name":"web","replicas":2,"status":"up"}]}),
                json!({"s":[{"name":"web","replicas":2}]}),
                Some(json!({"s":[{"name":"web","replicas":2}]}))
            ),
            json!({"s":[{"name":"web","replicas":2,"status":"up"}]})
        );
    }

    #[test]
    fn merge_dedups_by_value() {
        assert_eq!(
            reconciled_arrays_base(json!({"a":[1, 1, 2]}), json!({"a":[2, 3, 3]}), None),
            json!({"a":[1, 2, 3]})
        );
    }

    #[test]
    fn merge_array_replaces_when_target_not_array() {
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":5}),
                json!({"a":[1, 2]}),
                Some(json!({"a":[1, 2]}))
            ),
            json!({"a":[1, 2]})
        );
    }

    #[test]
    fn merge_managed_list_dropped_whole_is_pruned_atomically() {
        // Whole-array drop from DESIRED is still the atomic prune path, even
        // under Merge (arrays are atomic leaf paths for pruning).
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":[1, 2],"z":9}),
                json!({}),
                Some(json!({"a":[1, 2]}))
            ),
            json!({"z":9})
        );
    }

    // ----- move-aware ordering (`merge`, GTS) -----

    #[test]
    fn merge_preserves_a_target_move() {
        // BASE [a,b,c]; the user moved a to the end in TARGET; DESIRED unchanged.
        // The move is the only change, so it wins.
        assert_eq!(
            reconciled_arrays_base(
                json!({"l":["b","c","a"]}),
                json!({"l":["a","b","c"]}),
                Some(json!({"l":["a","b","c"]}))
            ),
            json!({"l":["b","c","a"]})
        );
    }

    #[test]
    fn merge_preserves_a_desired_move() {
        // Symmetric: DESIRED moves c to the front, TARGET unchanged -> move wins.
        assert_eq!(
            reconciled_arrays_base(
                json!({"l":["a","b","c"]}),
                json!({"l":["c","a","b"]}),
                Some(json!({"l":["a","b","c"]}))
            ),
            json!({"l":["c","a","b"]})
        );
    }

    #[test]
    fn merge_move_and_insert_combine() {
        // BASE [a,b,c]; TARGET moves c to the front; DESIRED inserts x between a
        // and b. Both non-conflicting changes land: c leads, x sits between a
        // and b.
        assert_eq!(
            reconciled_arrays_base(
                json!({"l":["c","a","b"]}),
                json!({"l":["a","x","b","c"]}),
                Some(json!({"l":["a","b","c"]}))
            ),
            json!({"l":["c","a","x","b"]})
        );
    }

    #[test]
    fn merge_is_idempotent_under_moves() {
        // Re-applying the reconciled result (same DESIRED/BASE) is a fixpoint.
        let t = json!({"l":["a","b","c"]});
        let d = json!({"l":["c","a","b"]});
        let b = json!({"l":["a","b","c"]});
        let once = reconciled_arrays_base(t, d.clone(), Some(b.clone()));
        let twice = reconciled_arrays_base(once.clone(), d, Some(b));
        assert_eq!(once, twice);
    }

    #[test]
    fn merge_worked_example() {
        // A full worked example: BASE TKQNFBP, TARGET KQTNJPFS, DESIRED TKMNPJFX.
        // Q and B are deleted on one branch (pruned); J/P form a contradictory-move
        // cycle. Expected linearization K{TM}N{JP}F{XS} -- our fixed tie-break
        // (TARGET before DESIRED) resolves the arbitrary pairs to KTMNJPFSX.
        assert_eq!(
            reconciled_arrays_base(
                json!({"l":["K", "Q", "T", "N", "J", "P", "F", "S"]}),
                json!({"l":["T", "K", "M", "N", "P", "J", "F", "X"]}),
                Some(json!({"l":["T", "K", "Q", "N", "F", "B", "P"]}))
            ),
            json!({"l":["K", "T", "M", "N", "J", "P", "F", "S", "X"]})
        );
    }

    // ----- conflict surfacing -----

    fn conflict_paths(t: Value, d: Value, b: Option<Value>) -> Vec<String> {
        let (_result, conflicts) = reconciled_with(t, d, b, &options(&[]));
        conflicts.iter().map(|c| c.path.render(".")).collect()
    }

    fn keyed_conflict_paths(
        target: Value,
        desired: Value,
        base: Option<Value>,
        global_keys: &[&str],
    ) -> Vec<String> {
        let opts = options(global_keys);
        let (_result, conflicts) = reconciled_with(target, desired, base, &opts);
        conflicts.iter().map(|c| c.path.render(".")).collect()
    }

    // ----- duplicate collapse -----

    /// Every warning a reconcile produced, rendered with `.` separators.
    fn warnings_of(t: Value, d: Value, global_keys: &[&str]) -> Vec<String> {
        let (_result, warnings) = reconciled_with(t, d, None, &options(global_keys));
        warnings.iter().map(|w| w.render(".")).collect()
    }

    #[test]
    fn merge_warns_when_target_repeats_an_element() {
        let warnings = warnings_of(json!({"l": ["a", "a", "b"]}), json!({"l": ["b"]}), &[]);
        assert_eq!(warnings.len(), 1, "got: {warnings:?}");
        assert!(
            warnings[0].contains("array `l` in TARGET holds \"a\" 2 times"),
            "got: {}",
            warnings[0]
        );
    }

    #[test]
    fn merge_warns_when_desired_repeats_an_element() {
        let warnings = warnings_of(json!({"l": ["b"]}), json!({"l": ["a", "a"]}), &[]);
        assert_eq!(warnings.len(), 1, "got: {warnings:?}");
        assert!(
            warnings[0].contains("array `l` in DESIRED holds \"a\" 2 times"),
            "got: {}",
            warnings[0]
        );
    }

    #[test]
    fn merge_does_not_warn_when_the_two_sides_share_an_element() {
        // The same value on both sides is the union working, not a collapse.
        assert!(warnings_of(json!({"l": ["a", "b"]}), json!({"l": ["a"]}), &[]).is_empty());
    }

    #[test]
    fn a_repeat_is_named_as_the_input_that_repeats_it_spells_it() {
        // TARGET spells the value `1.0`; DESIRED's repeat is its own `1`.
        let warnings = warnings_of(json!({"l": [1.0]}), json!({"l": [1, 1]}), &[]);
        assert_eq!(
            warnings,
            [
                "array `l` in DESIRED holds 1 2 times; array membership is a set, so one is in \
              the result"
            ],
        );
    }

    #[test]
    fn keyed_merge_warns_when_one_side_repeats_a_key() {
        // Two records with the same key: only the first survives, so the second
        // record's fields are dropped entirely.
        let warnings = warnings_of(
            json!({"l": [{"id": "a", "v": 1}, {"id": "a", "v": 2}]}),
            json!({"l": [{"id": "a", "v": 3}]}),
            &["id"],
        );
        assert_eq!(warnings.len(), 1, "got: {warnings:?}");
        assert!(
            warnings[0].contains("array `l` in TARGET holds [id=\"a\"] 2 times"),
            "got: {}",
            warnings[0]
        );
    }

    /// A path of object keys.
    fn keys(segments: &[&str]) -> ManagedPath {
        segments.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn merge_conflict_names_the_conflicting_elements() {
        // The conflict carries the elements caught in the contradictory reorder.
        let (_result, conflicts) = reconciled_with(
            json!({"l": ["x", "y"]}),
            json!({"l": ["y", "x"]}),
            None,
            &Options::default(),
        );
        assert_eq!(conflicts.len(), 1);
        let WarningKind::ContradictoryReorder { elements } = &conflicts[0].kind else {
            panic!(
                "expected a contradictory-reorder warning, got: {}",
                conflicts[0].render(".")
            );
        };
        assert_eq!(j(&Node::Array(elements.clone())), json!(["x", "y"]));
    }

    #[test]
    fn merge_reports_contradictory_reorder() {
        // TARGET and DESIRED order the same two elements oppositely, with no BASE
        // to arbitrate -> a conflict at path `l`.
        assert_eq!(
            conflict_paths(json!({"l": ["x", "y"]}), json!({"l": ["y", "x"]}), None),
            vec!["l"]
        );
    }

    #[test]
    fn merge_conflict_path_is_nested_and_dotted() {
        assert_eq!(
            conflict_paths(
                json!({"a": {"b": {"tags": ["x", "y"]}}}),
                json!({"a": {"b": {"tags": ["y", "x"]}}}),
                None
            ),
            vec!["a.b.tags"]
        );
    }

    #[test]
    fn merge_clean_reorder_is_not_a_conflict() {
        // Only DESIRED moves an element; TARGET agrees with BASE -> no contradiction.
        assert!(conflict_paths(
            json!({"l": ["a", "b", "c"]}),
            json!({"l": ["c", "a", "b"]}),
            Some(json!({"l": ["a", "b", "c"]}))
        )
        .is_empty());
    }

    #[test]
    fn keyed_conflict_inside_a_record_points_into_it() {
        // A keyed `servers` list where the `web` record's nested `tags` array is
        // reordered contradictorily -> the conflict locates down to the record.
        assert_eq!(
            keyed_conflict_paths(
                json!({"servers": [{"name": "web", "tags": ["x", "y"]}]}),
                json!({"servers": [{"name": "web", "tags": ["y", "x"]}]}),
                None,
                &["name"],
            ),
            vec!["servers[name=\"web\"].tags"]
        );
    }

    #[test]
    fn a_composite_key_value_renders_in_the_element_selector() {
        // A merge key whose field holds an object rather than a scalar. Degenerate
        // -- real keys are scalars -- but the selector still has to render it, and
        // the rendering is user-visible in a conflict path and in a collapse
        // warning, so pin it rather than leaving it to whichever renderer happens
        // to be wired up. The value renders as `--diff` renders it anywhere else;
        // only the `[field=` around it belongs to the selector.
        assert_eq!(
            keyed_conflict_paths(
                json!({"servers": [{"name": {"host": "web", "port": 80}, "tags": ["x", "y"]}]}),
                json!({"servers": [{"name": {"host": "web", "port": 80}, "tags": ["y", "x"]}]}),
                None,
                &["name"],
            ),
            vec!["servers[name={\"host\":\"web\",\"port\":80}].tags"]
        );
    }

    #[test]
    fn keyed_record_reorder_conflict_reports_at_the_array() {
        // Reordering the keyed records themselves contradictorily is an ordering
        // conflict of the array -> reported at `servers`, with no element selector.
        assert_eq!(
            keyed_conflict_paths(
                json!({"servers": [{"name": "a"}, {"name": "b"}]}),
                json!({"servers": [{"name": "b"}, {"name": "a"}]}),
                None,
                &["name"],
            ),
            vec!["servers"]
        );
    }

    // ----- scaling -----

    /// Elements per array, or keys per object, in the scaling tests: large enough
    /// that a step quadratic in it outlasts [`within_a_minute`] in a debug build,
    /// small enough that the work finishes there in seconds.
    const SCALE: i64 = 200_000;

    /// Reconcile `{"a": target}` toward `{"a": desired}` (against `{"a": base}`
    /// when given) within [`within_a_minute`]'s limit. Returns the warning count.
    fn reconciles_in_time(
        target: Vec<Node<JsonLeaf>>,
        desired: Vec<Node<JsonLeaf>>,
        base: Option<Vec<Node<JsonLeaf>>>,
        global_keys: &'static [&'static str],
    ) -> usize {
        within_a_minute(move || {
            let doc = |elements| Node::Map([("a".to_string(), Node::Array(elements))].into());
            let (_, warnings) = reconcile(
                &doc(target),
                &doc(desired),
                base.map(doc).as_ref(),
                &options(global_keys),
            );
            warnings.len()
        })
    }

    fn numbers(values: impl IntoIterator<Item = i64>) -> Vec<Node<JsonLeaf>> {
        values
            .into_iter()
            .map(|i| Node::Leaf(JsonLeaf::Int(i)))
            .collect()
    }

    /// A deterministic shuffle of `0..len`, so the test needs no dependency.
    fn shuffled(len: i64, mut state: u64) -> Vec<Node<JsonLeaf>> {
        let mut elements: Vec<i64> = (0..len).collect();
        for i in (1..elements.len()).rev() {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            elements.swap(i, (state >> 33) as usize % (i + 1));
        }
        numbers(elements)
    }

    // Every survivor is its own component, so the sort places one component per
    // element.
    #[test]
    fn merging_overlapping_arrays_scales() {
        let half = SCALE / 2;
        let warnings =
            reconciles_in_time(numbers(0..SCALE), numbers(half..SCALE + half), None, &[]);
        assert_eq!(warnings, 0);
    }

    // BASE holds the odd elements first, TARGET holds everything ascending and
    // DESIRED reverses everything after `0`, so nearly every pair of elements is
    // reordered by one side and the whole array is sorted.
    #[test]
    fn merging_a_reorder_on_both_sides_scales() {
        let pairs = SCALE / 2;
        let target = [0]
            .into_iter()
            .chain((1..=pairs).flat_map(|i| [2 * i - 1, 2 * i]));
        let desired = [0]
            .into_iter()
            .chain((1..=pairs).rev().flat_map(|i| [2 * i, 2 * i - 1]));
        let base = (1..=pairs)
            .map(|i| 2 * i - 1)
            .chain((1..=pairs).map(|i| 2 * i));
        let warnings =
            reconciles_in_time(numbers(target), numbers(desired), Some(numbers(base)), &[]);
        assert_eq!(warnings, 0);
    }

    // Two unrelated shuffles of BASE contradict each other almost everywhere, so
    // the array has no order and nearly every element is named in the warning.
    #[test]
    fn merging_contradictory_shuffles_scales() {
        let warnings = reconciles_in_time(
            shuffled(SCALE, 1),
            shuffled(SCALE, 2),
            Some(numbers(0..SCALE)),
            &[],
        );
        assert_eq!(warnings, 1);
    }

    // Each value is held twice on each side, so every one of them is a repeat to
    // report.
    #[test]
    fn merging_values_full_of_repeats_scales() {
        let (half, quarter) = (SCALE / 2, SCALE / 4);
        let twice = |range: std::ops::Range<i64>| numbers(range.flat_map(|i| [i, i]));
        let warnings =
            reconciles_in_time(twice(0..half), twice(quarter..half + quarter), None, &[]);
        assert_eq!(warnings, 2 * half as usize);
    }

    // The same with each key held by two records on each side.
    #[test]
    fn merging_records_full_of_repeats_scales() {
        let (half, quarter) = (SCALE / 2, SCALE / 4);
        let records = |range: std::ops::Range<i64>| -> Vec<Node<JsonLeaf>> {
            range
                .flat_map(|i| {
                    [0, 1].map(|v| {
                        Node::Map(
                            [
                                ("id".to_string(), Node::Leaf(JsonLeaf::Int(i))),
                                ("v".to_string(), Node::Leaf(JsonLeaf::Int(v))),
                            ]
                            .into(),
                        )
                    })
                })
                .collect()
        };
        let warnings = reconciles_in_time(
            records(0..half),
            records(quarter..half + quarter),
            None,
            &["id"],
        );
        assert_eq!(warnings, 2 * half as usize);
    }

    // Every odd key leaves DESIRED: two in three are leaves the prune deletes, the
    // rest objects it empties and the collapse deletes. Deleting either kind one
    // at a time would shift the keys after it, once per key.
    #[test]
    fn pruning_half_of_a_long_object_scales() {
        let object = |step: usize| -> Node<JsonLeaf> {
            let entries = (0..SCALE).step_by(step).map(|i| {
                let leaf = Node::Leaf(JsonLeaf::Int(i));
                let value = if i % 3 == 0 {
                    Node::Map([("v".to_string(), leaf)].into())
                } else {
                    leaf
                };
                (format!("k{i}"), value)
            });
            Node::Map([("a".to_string(), Node::Map(entries.collect()))].into())
        };
        let (target, desired) = (object(1), object(2));
        let result = within_a_minute(move || {
            reconcile(&target, &desired, Some(&target), &Options::default()).0
        });
        assert_eq!(result, object(2));
    }

    // ----- helper-level unit tests -----

    #[test]
    fn candidates_matches_exact_path_else_global() {
        let mk = MergeKeys {
            global: vec!["gid".to_string()],
            scoped: HashMap::from([(keys(&["a", "items"]), vec!["id".to_string()])]),
            ..MergeKeys::default()
        };
        // Exact path -> the scope's fields.
        assert_eq!(mk.candidates(&keys(&["a", "items"])), ["id".to_string()]);
        // The same leaf name at another depth does NOT match the scope -> global.
        assert_eq!(mk.candidates(&keys(&["items"])), ["gid".to_string()]);
        assert_eq!(mk.candidates(&keys(&["b", "items"])), ["gid".to_string()]);
    }

    #[test]
    fn candidates_empty_without_scope_or_global() {
        assert!(MergeKeys::default().candidates(&keys(&["x"])).is_empty());
    }

    #[test]
    fn an_array_is_keyed_only_by_candidates_every_element_carries() {
        let mk = MergeKeys {
            global: strings(&["gid"]),
            scoped: HashMap::from([(keys(&["a"]), strings(&["id"]))]),
            ..MergeKeys::default()
        };
        let carries = |fields: &[&str]| {
            let fields = strings(fields);
            move |candidates: &[String]| candidates == fields
        };
        assert_eq!(
            mk.keyed_by(&keys(&["a"]), carries(&["id"])),
            Some(&strings(&["id"])[..])
        );
        assert_eq!(
            mk.keyed_by(&keys(&["b"]), carries(&["gid"])),
            Some(&strings(&["gid"])[..])
        );
        assert_eq!(mk.keyed_by(&keys(&["a"]), |_| false), None);
        assert_eq!(MergeKeys::default().keyed_by(&keys(&["a"]), |_| true), None);
    }

    #[test]
    fn leaf_paths_treats_arrays_as_atomic() {
        let mut paths = n(json!({"a":1,"b":{"c":2},"d":[1,2]})).leaf_paths();
        paths.sort();
        assert_eq!(paths, vec![keys(&["a"]), keys(&["b", "c"]), keys(&["d"])]);
    }

    #[test]
    fn get_path_reads_nested_and_misses() {
        let v = n(json!({"a":{"b":7}}));
        assert_eq!(v.get_path(&keys(&["a", "b"])), Some(&n(json!(7))));
        assert_eq!(v.get_path(&keys(&["a", "x"])), None);
        assert_eq!(v.get_path(&keys(&["nope"])), None);
    }

    #[test]
    fn del_paths_guards_empty_path_and_non_object() {
        // Empty path: no-op.
        let mut v = n(json!({"a":1}));
        v.del_paths([&keys(&[])]);
        assert_eq!(v, n(json!({"a":1})));

        // Descending into a non-object value: no-op.
        let mut scalar = n(json!(5));
        scalar.del_paths([&keys(&["a"])]);
        assert_eq!(scalar, n(json!(5)));
        let mut nested_scalar = n(json!({"a":5}));
        nested_scalar.del_paths([&keys(&["a", "b"])]);
        assert_eq!(nested_scalar, n(json!({"a":5})));

        // Happy path still deletes.
        let mut nested = n(json!({"a":{"b":1}}));
        nested.del_paths([&keys(&["a", "b"])]);
        assert_eq!(nested, n(json!({"a":{}})));
    }

    #[test]
    fn del_paths_keeps_the_survivors_order_in_every_map() {
        let mut v = n(json!({"z":1,"a":{"y":1,"b":2,"x":3,"c":4},"m":2,"b":3,"k":4}));
        v.del_paths(&[
            keys(&["a", "b"]),
            keys(&["m"]),
            keys(&["a", "c"]),
            keys(&["missing"]),
            keys(&["z"]),
        ]);
        let order =
            |node: &Node<JsonLeaf>| node.as_map().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(order(&v), ["a", "b", "k"]);
        assert_eq!(order(v.get_path(&keys(&["a"])).unwrap()), ["y", "x"]);
    }

    /// `MergeKeys::parse` as `(global, scoped)`, with owned strings built from
    /// `&str` literals and each scope `ManagedPath` flattened to its keys, so the
    /// expectations stay readable.
    fn parsed(specs: &[&str], sep: &str) -> (Vec<String>, HashMap<Vec<String>, Vec<String>>) {
        let keys = MergeKeys::parse(&strings(specs), sep).unwrap();
        let scoped = keys
            .scoped
            .into_iter()
            .map(|(path, fields)| (path.to_vec(), fields))
            .collect();
        (keys.global, scoped)
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_bare_field_list_is_global_and_trimmed() {
        let (global, scoped) = parsed(&[" name , id ", "a,,b"], ".");
        assert_eq!(global, strings(&["name", "id", "a", "b"]));
        assert!(scoped.is_empty());
    }

    #[test]
    fn a_scope_splits_on_the_format_separator() {
        let (global, scoped) = parsed(&["spec.containers=name"], ".");
        assert!(global.is_empty());
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["spec", "containers"]), strings(&["name"]))])
        );

        let (_, plist) = parsed(&["spec:containers=name"], ":");
        assert_eq!(
            plist,
            HashMap::from([(strings(&["spec", "containers"]), strings(&["name"]))])
        );
        // The other format's separator is part of the key, not a split.
        let (_, dotted) = parsed(&["spec:containers=name"], ".");
        assert_eq!(
            dotted,
            HashMap::from([(strings(&["spec:containers"]), strings(&["name"]))])
        );
    }

    #[test]
    fn scope_segments_are_trimmed() {
        let (_, scoped) = parsed(&[" a . b = f "], ".");
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["a", "b"]), strings(&["f"]))])
        );
    }

    #[test]
    fn a_spec_with_no_field_or_an_empty_path_or_key_is_refused() {
        for (spec, sep, reason) in [
            ("", ".", "names no FIELD"),
            (",", ".", "names no FIELD"),
            ("servers=", ".", "names no FIELD"),
            ("servers= , ", ":", "names no FIELD"),
            ("=name", ".", "has an empty PATH"),
            (" =name", ":", "has an empty PATH"),
            (".=name", ".", "has an empty key"),
            ("a..b=name", ".", "has an empty key"),
            ("a: :b=name", ":", "has an empty key"),
        ] {
            let error = MergeKeys::parse(&strings(&["id", spec]), sep)
                .err()
                .unwrap_or_else(|| panic!("{spec:?} was accepted"));
            assert!(error.starts_with(&format!("{spec:?} {reason}")), "{error}");
        }
        // The same characters are an ordinary key in the other format.
        let (_, scoped) = parsed(&[".=name"], ":");
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["."]), strings(&["name"]))])
        );
    }

    #[test]
    fn repeated_specs_extend_the_same_rule() {
        let (global, scoped) = parsed(&["servers=name", "id", "servers=id", "key"], ".");
        assert_eq!(global, strings(&["id", "key"]));
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["servers"]), strings(&["name", "id"]))])
        );
    }
}
