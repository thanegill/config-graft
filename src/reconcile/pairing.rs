//! Which records of the keyed arrays the merge paired ([`Pairing`]).

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

use indexmap::IndexMap;

/// Which of TARGET's and DESIRED's records the merge made each keyed record of the
/// result from. Whatever walks the result beside the inputs afterwards reads it here:
/// a second answer to the question could differ from the merge's.
#[derive(Debug, Default)]
pub(crate) struct Pairing {
    /// Below a map, under the keys that hold a paired record at any depth.
    keys: IndexMap<String, Pairing>,
    /// Of an array, in the result's order.
    records: Vec<PairedRecord>,
}

/// One record of a keyed array the merge made from one of each side's.
#[derive(Debug)]
pub(crate) struct PairedRecord {
    /// Its index in the result's array, TARGET's and DESIRED's.
    pub(crate) result: usize,
    pub(crate) target: usize,
    pub(crate) desired: usize,
    below: Option<Box<Pairing>>,
}

impl Pairing {
    fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.records.is_empty()
    }

    /// The pairing below `key`, if any record there was paired.
    pub(crate) fn key(&self, key: &str) -> Option<&Pairing> {
        self.keys.get(key)
    }

    pub(crate) fn records(&self) -> &[PairedRecord] {
        &self.records
    }

    /// The pairing inside the record at `result` in the result's array, if any record
    /// there was paired.
    pub(crate) fn below(&self, result: usize) -> Option<&Pairing> {
        let at = self
            .records
            .binary_search_by_key(&result, |record| record.result)
            .ok()?;
        self.records[at].below()
    }

    pub(super) fn insert(&mut self, key: &str, below: Pairing) {
        if !below.is_empty() {
            self.keys.insert(key.to_owned(), below);
        }
    }

    /// Put an array's records in the result's order, once all are in.
    pub(super) fn settle(&mut self) {
        self.records.sort_unstable_by_key(|record| record.result);
    }

    pub(super) fn push(&mut self, [result, target, desired]: [usize; 3], below: Pairing) {
        self.records.push(PairedRecord {
            result,
            target,
            desired,
            below: (!below.is_empty()).then(|| Box::new(below)),
        });
    }
}

impl PairedRecord {
    /// The pairing inside the record, if any record there was paired.
    pub(crate) fn below(&self) -> Option<&Pairing> {
        self.below.as_deref()
    }
}

/// For each element of `result`, a list the merge made out of `target`'s, the index of
/// the one there it came from. For a record the merge paired, that is the one `pairing`,
/// the list's own, names; for any other its equal, the first copy of a repeated one from
/// the first there and so on, as the merge counts them. An element with neither is new,
/// and so is a changed record without a `pairing`.
pub(crate) fn origins<T: Eq + Hash>(
    pairing: Option<&Pairing>,
    target: &[T],
    result: &[T],
) -> Vec<Option<usize>> {
    let mut origins = vec![None; result.len()];
    let mut is_taken = vec![false; target.len()];
    for record in pairing.map_or(&[][..], Pairing::records) {
        origins[record.result] = Some(record.target);
        is_taken[record.target] = true;
    }
    let mut equal: HashMap<&T, VecDeque<usize>> = HashMap::with_capacity(target.len());
    for (at, element) in target.iter().enumerate().filter(|&(at, _)| !is_taken[at]) {
        equal.entry(element).or_default().push_back(at);
    }
    for (origin, element) in origins.iter_mut().zip(result) {
        if origin.is_none() {
            *origin = equal.get_mut(element).and_then(VecDeque::pop_front);
        }
    }
    origins
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_element_no_record_was_made_from_is_paired_with_its_equal() {
        for (target, result, expected) in [
            ("abc", "cxa", vec![Some(2), None, Some(0)]),
            ("aba", "baa", vec![Some(1), Some(0), Some(2)]),
            ("axa", "xa", vec![Some(1), Some(0)]),
            ("aaba", "aaa", vec![Some(0), Some(1), Some(3)]),
            ("a", "aa", vec![Some(0), None]),
            ("", "a", vec![None]),
        ] {
            let [target, result] = [target, result].map(|list| list.chars().collect::<Vec<_>>());
            assert_eq!(
                origins(None, &target, &result),
                expected,
                "{target:?} {result:?}"
            );
        }
    }

    #[test]
    fn a_record_the_merge_paired_comes_from_the_one_it_was_made_from() {
        let mut inner = Pairing::default();
        inner.push([0, 3, 0], Pairing::default());
        let mut pairing = Pairing::default();
        pairing.push([2, 1, 0], inner);
        pairing.push([0, 0, 1], Pairing::default());
        pairing.settle();
        // The merge made "b" of the first, though the last equals it.
        assert_eq!(
            origins(Some(&pairing), &["a", "c", "b"], &["b", "b", "d"]),
            [Some(0), Some(2), Some(1)]
        );
        // Nor does it leave the first for another that equals it.
        assert_eq!(
            origins(Some(&pairing), &["b", "c", "b"], &["d", "b", "e"]),
            [Some(0), Some(2), Some(1)]
        );
        assert!(pairing.below(0).is_none());
        assert!(pairing.below(1).is_none());
        assert_eq!(pairing.below(2).unwrap().records()[0].target, 3);
    }

    #[test]
    fn pairing_the_elements_of_a_long_list_scales() {
        const ELEMENTS: usize = 100_000;
        let origins = crate::test_support::within_a_minute(|| {
            let target: Vec<usize> = (0..ELEMENTS).map(|i| i / 2).collect();
            let result: Vec<usize> = target.iter().rev().copied().collect();
            origins(None, &target, &result)
        });
        assert!(origins.iter().all(Option::is_some));
    }
}
