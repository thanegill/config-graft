//! Scoped merge keys that name a list but no element of it.

use super::arrays::{key_of, merge_key_fields};
use super::merged::first_index_by_key;
use super::{ManagedPath, Options};
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Step, Warning, WarningKind};

/// A warning for each array `desired` holds that a scoped `--merge-key` names while
/// none of its elements, `target`'s or `desired`'s, carries any of the key's fields,
/// most often because one is misspelt. Such an array is matched by whole value, which
/// keeps an element either side edited twice. An array with no elements says nothing
/// about the key, and one some elements of which carry it is the ordinary fallback.
/// A record is walked into only where the merge matches it by key, since scopes start
/// again there and nowhere else. An array only `target` holds is not combined with
/// anything, so how it would be matched does not matter.
pub(super) fn uncarried_keys<L: Leaf>(
    target: &Node<L>,
    desired: &Node<L>,
    opts: &Options,
) -> Vec<Warning<L>> {
    if opts.merge_keys.scoped.is_empty() {
        return Vec::new();
    }
    walk(Some(target), desired, opts, &mut ManagedPath::new())
}

/// [`uncarried_keys`] below one node, each warning's path relative to it. `scope` is
/// the path merge-key candidates are looked up by.
fn walk<L: Leaf>(
    target: Option<&Node<L>>,
    desired: &Node<L>,
    opts: &Options,
    scope: &mut ManagedPath,
) -> Vec<Warning<L>> {
    let mut warnings = Vec::new();
    match desired {
        Node::Leaf(_) => {}
        Node::Map(map) => {
            for (key, desired) in map {
                let target = target.and_then(|target| target.as_map()?.get(key));
                scope.push(key.clone());
                for mut warning in walk(target, desired, opts, scope) {
                    warning.path.prepend(Step::Key(key.clone()));
                    warnings.push(warning);
                }
                scope.pop();
            }
        }
        Node::Array(desired) => {
            let target: &[Node<L>] = match target {
                Some(Node::Array(target)) => target,
                _ => &[],
            };
            if let Some(given) = opts.merge_keys.scope_as_given(scope) {
                let fields = opts.merge_keys.candidates(scope);
                let mut elements = target.iter().chain(desired).peekable();
                if elements.peek().is_some() && elements.all(|e| key_of(e, fields).is_none()) {
                    warnings.push(Warning {
                        path: DiagnosticPath::new(),
                        kind: WarningKind::UncarriedMergeKey {
                            scope: given.to_owned(),
                            fields: fields.iter().map(|field| field.to_vec()).collect(),
                        },
                    });
                }
            }
            let Some(keys) = merge_key_fields(target, desired, opts, scope) else {
                return warnings;
            };
            let target_first = first_index_by_key(target, keys);
            let desired_first = first_index_by_key(desired, keys);
            for (index, record) in desired.iter().enumerate() {
                let Some(identity) = key_of(record, keys) else {
                    continue;
                };
                if desired_first.get(&identity) != Some(&index) {
                    continue;
                }
                let target = target_first.get(&identity).map(|&index| &target[index]);
                for mut warning in walk(target, record, opts, &mut ManagedPath::new()) {
                    let (field, value) = identity;
                    warning.path.prepend(Step::Selector {
                        field: field.to_vec(),
                        value: value.to_string(),
                    });
                    warnings.push(warning);
                }
            }
        }
    }
    warnings
}
