//! A walk over what the reconcile merged, pairing each node of the result with
//! the TARGET and DESIRED nodes the engine merged it from, for a format that
//! settles in the result what its syntax cannot hold.

use std::collections::HashMap;

use super::arrays::{key_of, merge_key_fields};
use super::{ManagedPath, Options};
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Step};

/// One node the reconcile merged: TARGET's and DESIRED's nodes there, and where
/// it is (a keyed record by its `[field=value]` selector).
pub(crate) struct Merged<'a, L: Leaf> {
    pub(crate) target: &'a Node<L>,
    pub(crate) desired: &'a Node<L>,
    pub(crate) path: &'a DiagnosticPath,
}

/// Calls `visit` on each node of `result` the reconcile merged out of `target`'s
/// and `desired`'s, outermost first, and lets it change that node: the roots,
/// each map key both inputs and the result hold and, under `--merge-key`, each
/// record the two inputs share, paired as the engine paired it, through
/// [`merge_key_fields`] and [`key_of`]. An element of an array matched by whole
/// value is taken whole, so nothing below one is visited. `visit` is given its
/// parent's context and returns its own, which the nodes below it are given;
/// what it removes from a node is not walked.
pub(crate) fn for_each_merged<L: Leaf, C>(
    target: &Node<L>,
    desired: &Node<L>,
    result: &mut Node<L>,
    opts: &Options,
    context: &C,
    visit: &mut impl FnMut(&C, Merged<'_, L>, &mut Node<L>) -> C,
) {
    let path = DiagnosticPath::new();
    let merged = Merged {
        target,
        desired,
        path: &path,
    };
    let context = visit(context, merged, result);
    walk_below(
        target,
        desired,
        result,
        opts,
        &mut ManagedPath::new(),
        &mut DiagnosticPath::new(),
        &context,
        visit,
    );
}

/// [`for_each_merged`]'s walk below one node. `scope` is the path merge-key
/// candidates are looked up by, which restarts inside a keyed record as the
/// engine's does.
#[allow(clippy::too_many_arguments)]
fn walk_below<L: Leaf, C>(
    target: &Node<L>,
    desired: &Node<L>,
    result: &mut Node<L>,
    opts: &Options,
    scope: &mut ManagedPath,
    path: &mut DiagnosticPath,
    context: &C,
    visit: &mut impl FnMut(&C, Merged<'_, L>, &mut Node<L>) -> C,
) {
    match (target, desired, result) {
        (Node::Map(target_map), Node::Map(desired_map), Node::Map(result_map)) => {
            for (key, result) in result_map.iter_mut() {
                let (Some(target), Some(desired)) = (target_map.get(key), desired_map.get(key))
                else {
                    continue;
                };
                scope.push(key.clone());
                path.push(Step::Key(key.clone()));
                let inner = visit(
                    context,
                    Merged {
                        target,
                        desired,
                        path,
                    },
                    result,
                );
                walk_below(target, desired, result, opts, scope, path, &inner, visit);
                scope.pop();
                path.pop();
            }
        }
        (Node::Array(target_seen), Node::Array(desired_seen), Node::Array(result_seen)) => {
            let Some(keys) = merge_key_fields(target_seen, desired_seen, opts, scope) else {
                return;
            };
            let (target_first, desired_first) = (
                first_index_by_key(target_seen, keys),
                first_index_by_key(desired_seen, keys),
            );
            for survivor in result_seen.iter_mut() {
                let Some((selector, target_index, desired_index)) = key_of(survivor, keys)
                    .and_then(|identity| {
                        let (field, value) = identity;
                        Some((
                            Step::Selector {
                                field: field.to_vec(),
                                value: value.to_string(),
                            },
                            *target_first.get(&identity)?,
                            *desired_first.get(&identity)?,
                        ))
                    })
                else {
                    continue;
                };
                let (target, desired) = (&target_seen[target_index], &desired_seen[desired_index]);
                path.push(selector);
                let inner = visit(
                    context,
                    Merged {
                        target,
                        desired,
                        path,
                    },
                    survivor,
                );
                walk_below(
                    target,
                    desired,
                    survivor,
                    opts,
                    &mut ManagedPath::new(),
                    path,
                    &inner,
                    visit,
                );
                path.pop();
            }
        }
        _ => {}
    }
}

/// Where each identity first appears among `seen`, which is the record the
/// engine merges for it.
pub(super) fn first_index_by_key<'a, L: Leaf>(
    seen: &'a [Node<L>],
    keys: &'a [ManagedPath],
) -> HashMap<(&'a [String], &'a Node<L>), usize> {
    let mut first = HashMap::new();
    for (index, element) in seen.iter().enumerate() {
        if let Some(identity) = key_of(element, keys) {
            first.entry(identity).or_insert(index);
        }
    }
    first
}
