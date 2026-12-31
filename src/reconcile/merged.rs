//! A walk over what the reconcile merged, pairing each node of the result with
//! the TARGET and DESIRED nodes the engine merged it from, for a format that
//! settles in the result what its syntax cannot hold.

use super::arrays::{key_of, merge_key_fields};
use super::{ManagedPath, Options, Pairing};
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
/// record the engine merged out of one of each input's, as `pairing` has it. An
/// element matched by whole value is taken whole, so nothing below one is visited.
/// `visit` is given its parent's context and returns its own, which the nodes below
/// it are given; what it removes from a node is not walked.
pub(crate) fn for_each_merged<L: Leaf, C>(
    target: &Node<L>,
    desired: &Node<L>,
    result: &mut Node<L>,
    pairing: &Pairing,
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
        Some(pairing),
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
    pairing: Option<&Pairing>,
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
                let below = pairing.and_then(|pairing| pairing.key(key));
                walk_below(
                    target, desired, result, below, opts, scope, path, &inner, visit,
                );
                scope.pop();
                path.pop();
            }
        }
        (Node::Array(target_seen), Node::Array(desired_seen), Node::Array(result_seen)) => {
            let Some(keys) = merge_key_fields(target_seen, desired_seen, opts, scope) else {
                return;
            };
            for record in pairing.map_or(&[][..], Pairing::records) {
                let survivor = &mut result_seen[record.result];
                let (field, value) = key_of(survivor, keys).expect("a paired record is keyed");
                let selector = Step::Selector {
                    field: field.to_vec(),
                    value: value.to_string(),
                };
                let (target, desired) =
                    (&target_seen[record.target], &desired_seen[record.desired]);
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
                    record.below(),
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
