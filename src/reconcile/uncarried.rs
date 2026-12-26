//! Scoped merge keys that name a list but no element of it.

use super::arrays::{key_of, merge_key_fields};
use super::merged::first_index_by_key;
use super::{ManagedPath, Options};
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Step, Warning, WarningKind};
use indexmap::IndexMap;

/// How many arrays a scope is reported for one by one. A scope inside a keyed record
/// names one in each, so a misspelt field would print a line per record.
const SHOWN: usize = 5;

/// An array none of whose elements carries a field of the scoped `--merge-key` naming
/// it.
struct Uncarried<'k> {
    path: DiagnosticPath,
    /// The scope as the user wrote it.
    scope: &'k str,
    fields: &'k [ManagedPath],
}

/// A warning for each array `desired` holds that a scoped `--merge-key` names while
/// none of its elements, `target`'s or `desired`'s, carries any of the key's fields,
/// most often because one is misspelt. Such an array is matched by whole value, which
/// keeps an element either side edited twice. An array with no elements says nothing
/// about the key, and one some elements of which carry it is the ordinary fallback.
/// A record is walked into only where the merge matches it by key, since scopes start
/// again there and nowhere else. An array only `target` holds is not combined with
/// anything, so how it would be matched does not matter. Past [`SHOWN`] arrays a scope
/// is reported once more, with how many are left.
pub(super) fn uncarried_keys<L: Leaf>(
    target: &Node<L>,
    desired: &Node<L>,
    opts: &Options,
) -> Vec<Warning<L>> {
    if opts.merge_keys.scoped.is_empty() {
        return Vec::new();
    }
    let mut by_scope: IndexMap<&str, Vec<Uncarried<'_>>> = IndexMap::new();
    for array in walk(Some(target), desired, opts, &mut ManagedPath::new()) {
        by_scope.entry(array.scope).or_default().push(array);
    }
    let mut warnings = Vec::new();
    for (scope, arrays) in by_scope {
        let total = arrays.len();
        for (index, array) in arrays.into_iter().take(SHOWN + 1).enumerate() {
            let scope = scope.to_owned();
            let fields = array.fields.iter().map(|field| field.to_vec()).collect();
            warnings.push(Warning {
                path: array.path,
                kind: if index < SHOWN {
                    WarningKind::UncarriedMergeKey { scope, fields }
                } else {
                    WarningKind::MoreUncarriedMergeKey {
                        scope,
                        fields,
                        more: total - SHOWN,
                    }
                },
            });
        }
    }
    warnings
}

/// The arrays [`uncarried_keys`] reports below one node, each path relative to it.
/// `scope` is the path merge-key candidates are looked up by.
fn walk<'k, L: Leaf>(
    target: Option<&Node<L>>,
    desired: &Node<L>,
    opts: &'k Options,
    scope: &mut ManagedPath,
) -> Vec<Uncarried<'k>> {
    let mut found = Vec::new();
    match desired {
        Node::Leaf(_) => {}
        Node::Map(map) => {
            for (key, desired) in map {
                let target = target.and_then(|target| target.as_map()?.get(key));
                scope.push(key.clone());
                for mut array in walk(target, desired, opts, scope) {
                    array.path.prepend(Step::Key(key.clone()));
                    found.push(array);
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
                    found.push(Uncarried {
                        path: DiagnosticPath::new(),
                        scope: given,
                        fields,
                    });
                }
            }
            let Some(keys) = merge_key_fields(target, desired, opts, scope) else {
                return found;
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
                for mut array in walk(target, record, opts, &mut ManagedPath::new()) {
                    let (field, value) = identity;
                    array.path.prepend(Step::Selector {
                        field: field.to_vec(),
                        value: value.to_string(),
                    });
                    found.push(array);
                }
            }
        }
    }
    found
}
