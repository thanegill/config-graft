//! Which records of the keyed arrays the merge paired ([`Pairing`]).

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
