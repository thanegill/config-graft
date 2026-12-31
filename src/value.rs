//! Internal value model the reconcile engine runs on, decoupled from any
//! serialization format.
//!
//! The engine never inspects a leaf's type -- for anything that isn't a map it
//! only clones it, compares it for equality, or treats it as an atomic path -- so
//! each format supplies **its own** leaf type (`L: Leaf`) rather than sharing one
//! enum that mixes every format's value space. `Node` is generic over that leaf
//! type; the per-format leaf enums and codecs live in `format`.

use std::hash::{Hash, Hasher};

use indexmap::IndexMap;

use crate::warning::{DiagnosticPath, Step};

/// A format's atomic leaf value. The engine treats leaves opaquely -- it only
/// needs `Clone` + `Eq` + `Hash` (and `Debug` for diagnostics/tests) -- plus
/// `Display`, the compact single-line rendering `--diff` is built from.
/// `Eq`/`Hash` let the array merge match elements through a `HashMap` instead of
/// quadratic linear scans; every impl must keep `Hash` consistent with
/// `Eq` (equal values hash equal).
pub trait Leaf: Clone + Eq + Hash + std::fmt::Debug + std::fmt::Display {
    /// True for a directory's own-attributes leaf, whose empty-string key is the
    /// reserved directory-attrs slot, not a real entry.
    fn is_dir_attrs(&self) -> bool {
        false
    }

    /// `self` and `new`, which differ but print alike, with what tells them apart, if
    /// there is anything to show.
    fn told_apart(&self, new: &Self) -> [String; 2] {
        [self.to_string(), new.to_string()]
    }
}

/// An `f64` that is `Eq` and `Hash`, so the float-carrying leaves can derive `Eq`
/// and keep `Hash` consistent with it.
///
/// Every `NaN` is one value, so a `NaN` leaf equals itself and hashes stably --
/// which a sound `Eq` and matching by hash both need. Every other value compares by
/// its bits, so `-0.0` and `0.0` differ: the sign survives into anything that
/// reads the file, so a DESIRED `-0.0` must be able to replace a `0.0`.
#[derive(Clone, Copy)]
pub struct CanonicalF64(pub f64);

impl CanonicalF64 {
    fn bits(self) -> u64 {
        if self.0.is_nan() {
            0x7ff8_0000_0000_0000
        } else {
            self.0.to_bits()
        }
    }
}

impl PartialEq for CanonicalF64 {
    fn eq(&self, other: &Self) -> bool {
        self.bits() == other.bits()
    }
}

impl Eq for CanonicalF64 {}

impl Hash for CanonicalF64 {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bits().hash(state);
    }
}

/// Shows the bare `f64`, so a leaf's derived `Debug` reads `Float(2.5)`.
impl std::fmt::Debug for CanonicalF64 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A reconcilable value over a format's leaf type `L`: an ordered string-keyed
/// map, an array, or an atomic leaf. Maps use `IndexMap` for insertion-order
/// preservation and order-stable removal (`shift_remove`), which
/// prune/collapse/diff/output all rely on.
///
/// A map carries no side payload: a format that needs per-map metadata (directory
/// mode's own mode/owner/xattrs) stores it as an ordinary leaf under a reserved
/// key, so it reconciles through the same machinery as any other entry (see
/// `format::directory`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Node<L: Leaf> {
    Map(IndexMap<String, Node<L>>),
    Array(Vec<Node<L>>),
    Leaf(L),
}

/// `Hash` for `Node`, hand-written to stay consistent with `IndexMap`'s
/// *order-independent* `PartialEq` (two maps with the same entries in a different
/// order are equal). A `#[derive(Hash)]` would hash the map in iteration order
/// -- order-dependent -- and break the `Eq`/`Hash` contract the array merge relies
/// on. `IndexMap` deliberately does not implement `Hash` for this reason,
/// so the `Map` arm combines each entry's `hash(k) ^ hash(v)` with a commutative
/// wrapping sum. `Array` and `Leaf` hash in order. Each variant hashes a
/// discriminant tag so a map, array, and leaf can't collide structurally.
impl<L: Leaf> Hash for Node<L> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Node::Map(m) => {
                0u8.hash(state);
                let mut acc: u64 = 0;
                for (k, v) in m {
                    let mut entry = std::collections::hash_map::DefaultHasher::new();
                    k.hash(&mut entry);
                    v.hash(&mut entry);
                    acc = acc.wrapping_add(entry.finish());
                }
                // Fold in the length too, so `{}` and a map whose entries happen
                // to sum to 0 stay distinguishable.
                m.len().hash(state);
                acc.hash(state);
            }
            Node::Array(a) => {
                1u8.hash(state);
                a.hash(state);
            }
            Node::Leaf(l) => {
                2u8.hash(state);
                l.hash(state);
            }
        }
    }
}

impl<L: Leaf> Node<L> {
    /// An empty map node (the "object"/"dictionary"/"mapping" shape).
    pub fn empty_map() -> Node<L> {
        Node::Map(IndexMap::new())
    }

    /// Whether this node is a map.
    pub fn is_map(&self) -> bool {
        matches!(self, Node::Map(..))
    }

    /// The underlying map, if this node is one.
    pub fn as_map(&self) -> Option<&IndexMap<String, Node<L>>> {
        match self {
            Node::Map(m) => Some(m),
            _ => None,
        }
    }

    /// The underlying map mutably, if this node is one.
    #[cfg(test)]
    pub fn as_map_mut(&mut self) -> Option<&mut IndexMap<String, Node<L>>> {
        match self {
            Node::Map(m) => Some(m),
            _ => None,
        }
    }

    /// Where `other` first differs from `self`, in `self`'s key order and then
    /// at keys only `other` holds: the path to a key one of them lacks, or to
    /// the first values that differ and are not both maps. `None` when equal.
    pub(crate) fn first_difference(&self, other: &Node<L>) -> Option<DiagnosticPath> {
        fn descend<L: Leaf>(a: &Node<L>, b: &Node<L>, path: &mut DiagnosticPath) -> bool {
            let (Node::Map(a), Node::Map(b)) = (a, b) else {
                return a != b;
            };
            for (key, a_value) in a {
                path.push(Step::Key(key.clone()));
                match b.get(key) {
                    Some(b_value) if !descend(a_value, b_value, path) => path.pop(),
                    _ => return true,
                }
            }
            match b.keys().find(|key| !a.contains_key(*key)) {
                Some(key) => {
                    path.push(Step::Key(key.clone()));
                    true
                }
                None => false,
            }
        }
        let mut path = DiagnosticPath::new();
        descend(self, other, &mut path).then_some(path)
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{DefaultHasher, Hash, Hasher};

    use super::CanonicalF64;

    fn hash_of(value: CanonicalF64) -> u64 {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn values_that_differ_hash_apart_and_every_nan_hashes_alike() {
        // Not required by the `Hash` contract; this guards against a constant hash.
        // `DefaultHasher::new()` is deterministic, so it is stable.
        let distinct = [0.0, -0.0, 1.0, 2.0, f64::INFINITY];
        for pair in distinct.windows(2) {
            assert_ne!(
                hash_of(CanonicalF64(pair[0])),
                hash_of(CanonicalF64(pair[1]))
            );
        }
        let payload_nan = f64::from_bits(0x7ff8_0000_0000_0001);
        assert_eq!(
            hash_of(CanonicalF64(f64::NAN)),
            hash_of(CanonicalF64(payload_nan))
        );
    }

    #[test]
    fn debug_shows_the_bare_float() {
        assert_eq!(format!("{:?}", CanonicalF64(2.5)), "2.5");
        assert_eq!(format!("{:?}", CanonicalF64(-0.0)), "-0.0");
    }

    #[test]
    fn first_difference_names_where_two_trees_part() {
        use crate::format::{Format, Yaml};
        let at = |a: &str, b: &str| {
            let (a, b) = (Yaml::parse(a.as_bytes()), Yaml::parse(b.as_bytes()));
            a.unwrap()
                .first_difference(&b.unwrap())
                .map(|path| path.render("."))
        };
        assert_eq!(at("a: 1\nb: {c: 2}\n", "b: {c: 2}\na: 1\n"), None);
        assert_eq!(
            at("a: 1\nb: {c: 2}\n", "a: 1\nb: {c: 3}\n").as_deref(),
            Some("b.c")
        );
        assert_eq!(at("a: 1\nb: 2\n", "b: 2\n").as_deref(), Some("a"));
        assert_eq!(at("a: 1\n", "a: 1\nz: 2\n").as_deref(), Some("z"));
        assert_eq!(at("a: [1, 2]\n", "a: [2, 1]\n").as_deref(), Some("a"));
        assert_eq!(at("a: {b: 1}\n", "a: 1\n").as_deref(), Some("a"));
        assert_eq!(at("a: 1\nb: 1\n", "a: 2\nb: 2\n").as_deref(), Some("a"));
        assert_eq!(at("x: 1\n", "{}\n").as_deref(), Some("x"));
    }
}
