//! Scoped merge keys that name a list but no element of it.

use super::arrays::{key_of, merge_key_fields};
use super::pairing::{PairedRecord, Pairing};
use super::{ManagedPath, Options};
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Step, Warning, WarningKind};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};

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
    pairing: &Pairing,
    opts: &Options,
) -> Vec<Warning<L>> {
    if opts.merge_keys.scoped.is_empty() {
        return Vec::new();
    }
    let mut by_scope: IndexMap<&str, Vec<Uncarried<'_>>> = IndexMap::new();
    for array in walk(
        Some(target),
        desired,
        Some(pairing),
        opts,
        &mut ManagedPath::new(),
    ) {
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
    pairing: Option<&Pairing>,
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
                let below = pairing.and_then(|pairing| pairing.key(key));
                for mut array in walk(target, desired, below, opts, scope) {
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
            let paired: HashMap<usize, &PairedRecord> = pairing
                .map_or(&[][..], Pairing::records)
                .iter()
                .map(|record| (record.desired, record))
                .collect();
            let mut named = HashSet::new();
            for (index, record) in desired.iter().enumerate() {
                let (field, value) =
                    key_of(record, keys).expect("gated: every desired element is keyed");
                // A record sharing a key with an earlier one is named the same.
                if !named.insert((field, value)) {
                    continue;
                }
                let pair = paired.get(&index);
                let target = pair.map(|pair| &target[pair.target]);
                let below = pair.and_then(|pair| pair.below());
                for mut array in walk(target, record, below, opts, &mut ManagedPath::new()) {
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
