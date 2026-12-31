//! How the target writes its keys and scalars, so that text written again from
//! the result keeps each key's type and the spelling of what did not change.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use saphyr_parser::ScalarStyle;

use super::yaml::{
    key_string, reads_as_plain_key, resolved, KeyKind, YamlLeaf, MAX_IMPLICIT_KEY_CHARS,
};
use super::yaml_tree::{Content, NodeId, Tree, FLOW_INDICATORS};
use crate::reconcile::{origins, Pairing};
use crate::value::Node;

/// The key `id` as the reader names it (see [`key_string`]), and its kind.
pub(super) fn key_of(tree: &Tree, id: NodeId) -> Option<(String, KeyKind)> {
    let key = tree.scalar(id)?;
    let saphyr::Yaml::Value(scalar) = &*resolved(&key) else {
        return None;
    };
    Some((key_string(scalar).ok()?, KeyKind::of(scalar)))
}

/// The tag of a key, or of the scalar it is an alias to.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum KeyTag {
    None,
    Str,
    Other,
}

pub(super) fn key_tag(tree: &Tree, key: NodeId) -> KeyTag {
    match &tree.resolved(key).tag {
        None => KeyTag::None,
        Some(placed) if placed.tag.is_yaml_core_schema() && placed.tag.suffix == "str" => {
            KeyTag::Str
        }
        Some(_) => KeyTag::Other,
    }
}

/// The keys at one place of the target and below it, for a value written again
/// from the result: each key it carries over keeps its type, and a key new to a
/// mapping takes its siblings' kind.
///
/// A place is the key path to a mapping, with every element of a sequence
/// counted as one place, so the records of one sequence share their keys: a new
/// record's keys take the kind its fellow records' keys share. The places are
/// nodes of a tree walked beside the value, since a path held for each would
/// grow with the square of the value's depth.
#[derive(Default)]
pub(super) struct KeySpellings {
    keys: HashMap<String, KnownKey>,
    /// What the elements hold, when the target has a sequence here.
    items: Option<Box<KeySpellings>>,
    /// What every key here is, settled when a new key first asks.
    shared: OnceCell<Option<SharedKind>>,
}

struct KnownKey {
    spelled: Spelled,
    under: KeySpellings,
}

/// How the target writes one key at one place.
#[derive(Clone, PartialEq)]
enum Spelled {
    As {
        text: String,
        kind: KeyKind,
    },
    /// As two kinds, behind a tag other than `!!str`, or as an alias to a number
    /// or bool, whose own text is not the key.
    Unknown,
}

/// The kind all the keys at one place share, and for floats their values.
struct SharedKind {
    kind: KeyKind,
    floats: HashSet<u64>,
}

impl Spelled {
    /// The key `id`, of `kind`.
    fn of(tree: &Tree, id: NodeId, kind: KeyKind) -> Self {
        let node = tree.node(id);
        let is_alias = matches!(node.content, Content::Alias(_));
        if key_tag(tree, id) == KeyTag::Other || (kind != KeyKind::String && is_alias) {
            return Spelled::Unknown;
        }
        Spelled::As {
            text: tree.src[node.start..node.end].to_string(),
            kind,
        }
    }

    fn kind(&self) -> Option<KeyKind> {
        match self {
            Spelled::As { kind, .. } => Some(*kind),
            Spelled::Unknown => None,
        }
    }
}

/// A float as a key of a set in which `-0.0` and `0.0` are one, as they are to
/// the readers that compare keys by value.
fn float_identity(text: &str) -> Option<u64> {
    text.parse::<f64>()
        .ok()
        .map(|float| (float + 0.0).to_bits())
}

impl KeySpellings {
    /// The keys of `id`, a value in the target.
    pub(super) fn of(tree: &Tree, id: NodeId) -> Self {
        let mut keys = KeySpellings::default();
        keys.add(tree, id);
        keys
    }

    fn add(&mut self, tree: &Tree, id: NodeId) {
        match &tree.resolved(id).content {
            Content::Mapping { entries, .. } => {
                for entry in entries {
                    if let Some((name, kind)) = key_of(tree, entry.key) {
                        self.add_key(tree, name, kind, entry.key)
                            .add(tree, entry.value);
                    }
                }
            }
            Content::Sequence { items, .. } => {
                let shared = self.items.get_or_insert_default();
                for item in items {
                    shared.add(tree, item.node);
                }
            }
            _ => {}
        }
    }

    /// Notes the key `id`, read as `name` of `kind`, and returns the place under
    /// it.
    pub(super) fn add_key(
        &mut self,
        tree: &Tree,
        name: String,
        kind: KeyKind,
        id: NodeId,
    ) -> &mut KeySpellings {
        let spelled = Spelled::of(tree, id, kind);
        let known = self.keys.entry(name).or_insert_with(|| KnownKey {
            spelled: spelled.clone(),
            under: KeySpellings::default(),
        });
        if known.spelled.kind() != spelled.kind() {
            known.spelled = Spelled::Unknown;
        }
        &mut known.under
    }

    /// The place under `key`, if the target has it here.
    pub(super) fn under(&self, key: &str) -> Option<&KeySpellings> {
        self.keys.get(key).map(|known| &known.under)
    }

    /// The place of a sequence's elements, if the target has one here.
    pub(super) fn items(&self) -> Option<&KeySpellings> {
        self.items.as_deref()
    }

    /// The text to write `key` as: the target's own when it has the key here as
    /// a number or bool; for a key new here, its own text when it is the
    /// canonical spelling of the kind every key here shares, and that kind is a
    /// number or a bool (`500` among `200` and `404`), and no float key here has
    /// its value (`-0.0` beside `0.0`, which would be one key twice); otherwise
    /// `None`, a string.
    pub(super) fn spell(&self, key: &str) -> Option<String> {
        if let Some(known) = self.keys.get(key) {
            return match &known.spelled {
                Spelled::As { text, kind } if *kind != KeyKind::String => Some(text.clone()),
                _ => None,
            };
        }
        let shared = self.shared.get_or_init(|| self.shared_kind()).as_ref()?;
        let is_a_sibling = float_identity(key).is_some_and(|key| shared.floats.contains(&key));
        (!is_a_sibling && reads_as_plain_key(key, shared.kind)).then(|| key.to_string())
    }

    fn shared_kind(&self) -> Option<SharedKind> {
        let mut kinds = self.keys.values().map(|known| known.spelled.kind());
        let kind = kinds.next()??;
        if !kinds.all(|other| other == Some(kind)) {
            return None;
        }
        let floats = match kind {
            KeyKind::Float => self
                .keys
                .keys()
                .filter_map(|key| float_identity(key))
                .collect(),
            _ => HashSet::new(),
        };
        Some(SharedKind { kind, floats })
    }

    /// [`KeySpellings::cannot_spell`] of the entry `key: value`.
    pub(super) fn cannot_spell_entry(&self, key: &str, value: &Node<YamlLeaf>) -> bool {
        self.keys.get(key).is_some_and(|known| {
            known.spelled == Spelled::Unknown || known.under.cannot_spell(value)
        })
    }

    /// Whether `value`, written here, holds a key whose type the target does not
    /// settle, so that writing it could give it another.
    pub(super) fn cannot_spell(&self, value: &Node<YamlLeaf>) -> bool {
        match value {
            Node::Map(map) => map
                .iter()
                .any(|(key, value)| self.cannot_spell_entry(key, value)),
            Node::Array(items) => self
                .items()
                .is_some_and(|keys| items.iter().any(|item| keys.cannot_spell(item))),
            Node::Leaf(_) => false,
        }
    }
}

/// Whether text is written in a flow collection or as a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Form {
    Block,
    Flow,
}

/// What a value written again from the result can take from the target.
#[derive(Clone, Copy)]
pub(super) struct Origin<'a> {
    tree: &'a Tree<'a>,
    keys: Option<&'a KeySpellings>,
    from: Option<Source<'a>>,
}

/// The node of the target a value came from.
#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    pub(super) node: NodeId,
    /// What the node held.
    pub(super) held: &'a Node<YamlLeaf>,
    /// The merge's pairing there, when it paired any record at the node or below it.
    pub(super) pairing: Option<&'a Pairing>,
}

impl<'a> Origin<'a> {
    /// The origin of a value written where the target's keys are `keys`, from the
    /// node `from` tells of, if it has one there.
    pub(super) fn new(
        tree: &'a Tree<'a>,
        keys: Option<&'a KeySpellings>,
        from: Option<Source<'a>>,
    ) -> Self {
        Origin { tree, keys, from }
    }

    /// For each entry of `map`, which came from here, the text to write its key
    /// as, `None` for a string, and the origin of its value.
    pub(super) fn entries(
        &self,
        map: &IndexMap<String, Node<YamlLeaf>>,
        form: Form,
    ) -> Vec<(Option<String>, Origin<'a>)> {
        let mut nodes = HashMap::new();
        let source = self.from.and_then(|source| {
            let node = self.tree.resolved(source.node);
            if let Content::Mapping { entries, .. } = &node.content {
                for entry in entries {
                    if let Some((name, _)) = key_of(self.tree, entry.key) {
                        nodes.insert(name, (entry.key, entry.value));
                    }
                }
            }
            Some((source, source.held.as_map()?))
        });
        map.keys()
            .map(|name| {
                let node = nodes.get(name);
                let spelled = self
                    .keys
                    .and_then(|keys| keys.spell(name))
                    .or_else(|| written_plain(self.tree, node?.0, form).map(str::to_string));
                let from = node.zip(source).and_then(|(&(_, node), (source, held))| {
                    Some(Source {
                        node,
                        held: held.get(name)?,
                        pairing: source.pairing.and_then(|pairing| pairing.key(name)),
                    })
                });
                let keys = self.keys.and_then(|keys| keys.under(name));
                (spelled, Origin::new(self.tree, keys, from))
            })
            .collect()
    }

    /// The origin of each of `items`, which came from here.
    pub(super) fn items(&self, items: &[Node<YamlLeaf>]) -> Vec<Origin<'a>> {
        let keys = self.keys.and_then(KeySpellings::items);
        let nowhere = Origin::new(self.tree, keys, None);
        let Some((source, Node::Array(held))) = self.from.map(|source| (source, source.held))
        else {
            return vec![nowhere; items.len()];
        };
        let node = self.tree.resolved(source.node);
        let Content::Sequence { items: nodes, .. } = &node.content else {
            return vec![nowhere; items.len()];
        };
        origins(source.pairing, held, items)
            .into_iter()
            .enumerate()
            .map(|(item, at)| {
                let from = at.and_then(|at| {
                    Some(Source {
                        node: nodes.get(at)?.node,
                        held: held.get(at)?,
                        pairing: source.pairing.and_then(|pairing| pairing.below(item)),
                    })
                });
                Origin::new(self.tree, keys, from)
            })
            .collect()
    }

    /// The target's own text for `leaf`, where the value it came from is a plain
    /// scalar that still holds it: another reader may take `0440`, `yes` or a date
    /// for something the text config-graft would write is not.
    pub(super) fn scalar(&self, leaf: &YamlLeaf, form: Form) -> Option<&'a str> {
        let source = self.from?;
        if !matches!(source.held, Node::Leaf(held) if held == leaf) {
            return None;
        }
        written_plain(self.tree, source.node, form)
    }
}

/// The text of the untagged plain scalar `id`, or of the one it is an alias to, if
/// it reads the same on one line anywhere in `form`, as a key too.
pub(super) fn written_plain<'a>(tree: &'a Tree<'_>, id: NodeId, form: Form) -> Option<&'a str> {
    let node = tree.resolved(id);
    let Content::Scalar {
        style: ScalarStyle::Plain,
        ..
    } = node.content
    else {
        return None;
    };
    let text = &tree.src[node.start..node.end];
    let reads_the_same = node.tag.is_none()
        && !text.contains(['\r', '\n'])
        && !text.starts_with("---")
        && !text.starts_with("...")
        && text.chars().count() <= MAX_IMPLICIT_KEY_CHARS
        && (form == Form::Block || !(text.contains(FLOW_INDICATORS) || text.ends_with(" -")));
    reads_the_same.then_some(text)
}
