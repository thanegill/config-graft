//! XML codec and leaf type (via `roxmltree`).
//!
//! A document maps onto [`Node`] the way `xmltodict` and nixpkgs'
//! `pkgs.formats.xml` write it: the root element is the one key of the root map,
//! an element with attributes or child elements is a map whose attributes are
//! `@name` keys and whose text, beside attributes, is `#text`, a text-only
//! element is a leaf, and a name repeated among siblings is an array of them.
//! Neither `@` nor `#` can start an XML name, so none of those keys can collide
//! with a child element's. Names are kept as written, prefix included, and a
//! namespace declaration is an attribute like any other.
//!
//! Whether a name is a list, and whether an element is text or a map, can only be
//! told from the documents that hold it, so [`Xml::unify`] settles both across
//! TARGET, DESIRED and BASE before they are reconciled.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::mem;
use std::rc::Rc;

use indexmap::IndexMap;

use super::{
    write_in_place, EditsInPlace, Format, FormatKind, InputPaths, ParseFailure, Written, MAX_DEPTH,
};
use crate::error::{Error, Refusal};
use crate::reconcile::merged::for_each_merged;
use crate::reconcile::{ManagedPath, MergeKeys, Options, Pairing};
use crate::render::quote;
use crate::value::{Leaf, Node};
use crate::warning::{DiagnosticPath, Step, Warning, WarningKind, NAMED};

/// XML codec.
pub struct Xml;

/// An attribute value or an element's text. XML has no types without a schema,
/// so every value is the string the file holds.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct XmlLeaf(pub String);

impl fmt::Display for XmlLeaf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&quote(&self.0))
    }
}

impl Leaf for XmlLeaf {}

/// The key an element's text takes beside its attributes.
pub(super) const TEXT_KEY: &str = "#text";

/// The key a document's DOCTYPE takes beside its root element's name, holding
/// the declaration as [`read_doctype`] normalizes it. `!` cannot start an XML
/// name, so no element's name is this.
pub(super) const DOCTYPE_KEY: &str = "!DOCTYPE";

/// The prefix an attribute's name takes as a key.
pub(super) const ATTRIBUTE_PREFIX: char = '@';

/// How deep elements may nest. Each element can sit in a list, which is a
/// container of its own, so an element counts as two of [`MAX_DEPTH`]'s levels.
const MAX_ELEMENT_DEPTH: usize = MAX_DEPTH / 2;

/// How many attributes one element may have, and how many namespace
/// declarations may be in scope at one. The parser compares each attribute
/// with every one before it to find a repeat, and each element's namespaces
/// with every one in scope, so one start tag holding tens of thousands of
/// attributes, or nested elements declaring as many prefixes between them, take
/// seconds; [`check_attribute_counts`] refuses either before the parser sees it.
const MAX_ATTRIBUTES: usize = 1024;
const _: () = assert!(
    MAX_ATTRIBUTES == 1024,
    "the refusals in check_attribute_counts name the cap"
);

/// What a document whose root element is `plist` is: one for the `plist`
/// subcommand, whose `<key>` and value siblings pair up by position, which a
/// mapping by element name would tear apart.
const PLIST: &str = "a plist (use the plist subcommand)";

impl Format for Xml {
    type Leaf = XmlLeaf;
    const KIND: FormatKind = FormatKind::Xml;
    /// The `--list` paths.
    type Flags = Vec<ManagedPath>;
    type Session = ();

    fn parse(bytes: &[u8]) -> Result<Node<XmlLeaf>, ParseFailure> {
        let text =
            std::str::from_utf8(bytes).map_err(|error| ParseFailure::not_utf8(bytes, error))?;
        let text = text.strip_prefix(super::BYTE_ORDER_MARK).unwrap_or(text);
        // An empty document is the empty mapping, as TOML's is: XML has no
        // document without a root element, and a DESIRED that manages nothing
        // needs one.
        if text.chars().all(is_xml_space) {
            return Ok(Node::empty_map());
        }
        let source = Source::of(text)?;
        let document = source.document()?;
        let root = document.root_element();
        check_depth(root)?;
        check_processing_instructions(text, &document, source.version)?;
        let name = written_name(text, root);
        if name == "plist" {
            return Err(ParseFailure::Unsupported(PLIST));
        }
        let mut map = IndexMap::with_capacity(2);
        if let Some(doctype) = &source.doctype {
            map.insert(
                DOCTYPE_KEY.to_owned(),
                Node::Leaf(XmlLeaf(doctype.value.clone())),
            );
        }
        map.insert(name.to_owned(), decode_element(&source, root)?);
        Ok(Node::Map(map))
    }

    fn session(_current: &[u8], _lists: &Vec<ManagedPath>) {}

    fn unify(
        merge_keys: &MergeKeys,
        lists: &Vec<ManagedPath>,
        paths: &InputPaths<'_>,
        target: &mut Node<XmlLeaf>,
        desired: &mut Node<XmlLeaf>,
        base: Option<&mut Node<XmlLeaf>>,
    ) -> Result<Vec<Warning<XmlLeaf>>, Error> {
        if let (Some(target_root), Some(desired_root)) = (root_name(target), root_name(desired)) {
            if target_root != desired_root {
                return Err(Error::XmlRootMismatch {
                    target: target_root.to_owned(),
                    desired: desired_root.to_owned(),
                    target_path: paths.target.to_owned(),
                    desired_path: paths.desired.to_owned(),
                });
            }
        }
        let mut document = Shape::default();
        // BASE shapes the paths, but only TARGET and DESIRED decide whether a
        // merge key can key a list, as the merge decides it from those two.
        let fields: Vec<&ManagedPath> = merge_keys.fields().collect();
        document.observe(target, Some(&fields), Input::Target);
        document.observe(desired, Some(&fields), Input::Desired);
        if let Some(base) = base.as_deref() {
            document.observe(base, None, Input::Base);
        }
        // Below the root element only: a document holds one, so it is never a list.
        for path in lists.iter().filter(|path| path.len() >= 2) {
            if let Some(shape) = document.at_mut(path) {
                shape.listed = true;
            }
        }
        let mut rules = KeyedLists {
            merge_keys,
            fields: &fields,
            unkeyed_scopes: BTreeMap::new(),
        };
        for (name, root) in &mut document.children {
            let mut path: ManagedPath = std::iter::once(name.clone()).collect();
            root.list_keyed(&mut rules, &mut path, true);
        }
        let unkeyed_scopes = rules
            .unkeyed_scopes
            .into_iter()
            .map(|(scope, fields)| Warning {
                path: DiagnosticPath::new(),
                kind: WarningKind::UnkeyedScope { scope, fields },
            });
        let warnings: Vec<_> = lists
            .iter()
            .filter(|path| path.len() < 2 || document.at(path).is_none())
            .map(|path| Warning {
                path: DiagnosticPath::new(),
                kind: WarningKind::UnusedList {
                    path: path.join(Self::KIND.path_sep()),
                    names_root: path.len() == 1 && document.children.contains_key(&path[0]),
                },
            })
            .chain(unkeyed_scopes)
            .collect();
        document.reshape(target, Role::Target, false, &Prefixes::default());
        document.reshape(desired, Role::Declared, false, &Prefixes::default());
        if let Some(base) = base {
            document.reshape(base, Role::Declared, false, &Prefixes::default());
        }
        refuse_nil_beside_content(desired, &Prefixes::default(), &mut DiagnosticPath::new())?;
        Ok(warnings)
    }

    /// A result the prune emptied of TARGET's root element keeps it, emptied, as
    /// the write does: a document needs one. An element the merge left holding
    /// text or an `xsi:nil` beside child elements takes DESIRED's side (see
    /// [`settle_content`]).
    fn settle_result(
        options: &Options,
        target: &Node<XmlLeaf>,
        desired: &Node<XmlLeaf>,
        pairing: &Pairing,
        result: &mut Node<XmlLeaf>,
    ) -> Vec<Warning<XmlLeaf>> {
        let warnings = settle_content(options, target, desired, pairing, result);
        *result = with_root_kept(target, result);
        warnings
    }

    fn serialize(
        result: &Node<XmlLeaf>,
        target: &Node<XmlLeaf>,
        current: &[u8],
        _session: &(),
        pairing: &Pairing,
    ) -> Result<Vec<u8>, Error> {
        write_in_place::<Xml>(current, target, result, pairing)
    }
}

impl EditsInPlace for Xml {
    fn write_canonical(result: &Node<XmlLeaf>) -> Result<String, Refusal> {
        let Some((name, element)) = only_root(result)? else {
            return Ok(String::new());
        };
        let mut out = String::from(if needs_1_1(element) {
            DECLARATION_1_1
        } else {
            DECLARATION
        });
        if let Some(Node::Leaf(XmlLeaf(doctype))) =
            result.as_map().and_then(|map| map.get(DOCTYPE_KEY))
        {
            out.push_str(&format!("<!DOCTYPE {doctype}>\n"));
        }
        write_element(
            &mut out,
            name,
            element,
            "",
            &Style::default(),
            &mut DiagnosticPath::new(),
        )?;
        Ok(out)
    }

    /// Edits TARGET in place, keeping what the result leaves alone as the app
    /// wrote it (see [`super::xml_edit`]).
    fn edit(
        body: &str,
        target: &Node<XmlLeaf>,
        result: &Node<XmlLeaf>,
        _pairing: &Pairing,
    ) -> Result<String, Error> {
        super::xml_edit::apply(body, target, result)
    }

    /// A result that pruned away TARGET's root element reads back as that root,
    /// emptied: a document needs one, so the write keeps it. The written
    /// document and the result are compared as [`Xml::unify`] would read them
    /// together, so an element the editor left written empty across lines, which
    /// the result holds as empty, reads back as it.
    fn reads_back(text: &str, result: &Node<XmlLeaf>, _how: Written) -> Result<(), Refusal> {
        if scan_prolog(text).is_ok_and(|prolog| prolog.version == Version::V1_0)
            && needs_1_1(result)
        {
            return Err(Refusal::because(
                "the result holds a control character XML 1.0 cannot, \
                 which only an XML 1.1 document can hold, as a reference",
            ));
        }
        let mut written = Xml::parse(text.as_bytes()).map_err(|failure| match failure {
            ParseFailure::Unsupported(UNDECLARED_PREFIX) => Refusal::because(
                "the written document would use a namespace prefix whose declaration \
                 the result drops",
            ),
            _ => Refusal::because("the written document would not parse"),
        })?;
        let mut expected = with_root_kept(&written, result);
        let mut document = Shape::default();
        document.observe(&written, None, Input::Target);
        document.observe(&expected, None, Input::Desired);
        document.reshape(&mut written, Role::Declared, false, &Prefixes::default());
        document.reshape(&mut expected, Role::Declared, false, &Prefixes::default());
        match canonical(&written).first_difference(&canonical(&expected)) {
            None => Ok(()),
            Some(at) => {
                Err(Refusal::because("the written document would read back differently").at(at))
            }
        }
    }
}

/// `result`'s root element, or `None` when it has none.
fn only_root(result: &Node<XmlLeaf>) -> Result<Option<(&String, &Node<XmlLeaf>)>, Refusal> {
    let mut roots = result
        .as_map()
        .into_iter()
        .flatten()
        .filter(|(key, _)| !is_value_key(key));
    let root = roots.next();
    if roots.next().is_some() {
        return Err(Refusal::because(
            "the result has more than one root element",
        ));
    }
    Ok(root)
}

/// Settles each element the merge made of TARGET's and DESIRED's, a record the
/// merge paired by its key included, that it left holding text beside child
/// elements, which XML cannot write, to DESIRED's side, as a value of another type
/// DESIRED gives replaces TARGET's in JSON: DESIRED's children replace TARGET's
/// text, and DESIRED's text replaces TARGET's children. No input holding children
/// keeps whitespace text beside them (see [`Shape`]), so any left is a value on one
/// line (`<sep> </sep>`) and settles the same way.
///
/// `xsi:nil` is settled here too, by one rule at every element the merge paired,
/// inside a keyed record as outside: a nil element holds no content, so
///
/// - DESIRED's nil, where TARGET's element is not nil, replaces TARGET's children
///   as its text would, with a warning naming them;
/// - DESIRED's nil removes TARGET's text, with a warning, and under `--no-prune`
///   keeps it, warning that the element holds both;
/// - DESIRED's content, where DESIRED says nothing of nil, removes TARGET's nil,
///   with a warning, and under `--no-prune` keeps it, warning likewise;
/// - DESIRED's nil spelled under another prefix than TARGET's takes TARGET's
///   spelling, so the element holds the attribute once.
///
/// Each input's nil, and the result's, is judged by its value, in its own
/// namespace scope, so two spellings of one nil are one, and a nil the result
/// does not write as one removes nothing. DESIRED's nil beside content of its
/// own is refused beforehand, by [`refuse_nil_beside_content`].
fn settle_content(
    options: &Options,
    target: &Node<XmlLeaf>,
    desired: &Node<XmlLeaf>,
    pairing: &Pairing,
    result: &mut Node<XmlLeaf>,
) -> Vec<Warning<XmlLeaf>> {
    fn says_nil(value: &Node<XmlLeaf>) -> bool {
        matches!(value, Node::Leaf(XmlLeaf(text)) if matches!(text.trim_matches(is_xml_space), "true" | "1"))
    }
    /// What to say of the elements past the first [`NAMED`] a warning of `kind`
    /// would name.
    fn further(kind: &WarningKind<XmlLeaf>) -> &'static str {
        match kind {
            WarningKind::XmlNilCleared => {
                "elements were xsi:nil in TARGET and lost it to the content DESIRED gives them"
            }
            WarningKind::XmlNilDropsContent { .. } => {
                "elements lost the content TARGET gave them because DESIRED makes them xsi:nil"
            }
            _ => "elements hold both xsi:nil and content, because --no-prune keeps TARGET's",
        }
    }
    let mut warnings = Vec::new();
    let mut more: IndexMap<&'static str, usize> = IndexMap::new();
    for_each_merged(
        target,
        desired,
        result,
        pairing,
        options,
        &(
            Prefixes::default(),
            Prefixes::default(),
            Prefixes::default(),
        ),
        &mut |(target_scope, desired_scope, result_scope), merged, element| {
            let target_scope = target_scope.within(merged.target);
            let desired_scope = desired_scope.within(merged.desired);
            let result_scope = result_scope.within(element);
            let mut warn = |kind| {
                let mut alike = warnings.iter().filter(|warning: &&Warning<_>| {
                    mem::discriminant(&warning.kind) == mem::discriminant(&kind)
                });
                if alike.nth(NAMED - 1).is_some() {
                    *more.entry(further(&kind)).or_default() += 1;
                    return;
                }
                warnings.push(Warning {
                    path: merged.path.clone(),
                    kind,
                });
            };
            let nil_key = |scope: &Prefixes, element| {
                scope
                    .nil(element)
                    .map(|(key, value, nil)| (key.to_owned(), value.clone(), nil))
            };
            let targets = nil_key(&target_scope, merged.target);
            let desireds = nil_key(&desired_scope, merged.desired);
            let target_nil = targets.as_ref().is_some_and(|(_, _, nil)| *nil);
            let mixed = has_children(element)
                && element
                    .as_map()
                    .is_some_and(|map| map.contains_key(TEXT_KEY));
            if let Node::Map(map) = element {
                // One attribute under two spellings: DESIRED's value under TARGET's.
                if let (Some((theirs, _, _)), Some((ours, value, _))) = (&targets, &desireds) {
                    if theirs != ours
                        && map.contains_key(theirs)
                        && map.contains_key(ours)
                        && result_scope.binds_nil(theirs)
                    {
                        map.shift_remove(ours);
                        map.insert(theirs.clone(), value.clone());
                    }
                }
                let result_nil = map
                    .iter()
                    .any(|(key, value)| result_scope.binds_nil(key) && says_nil(value));
                let desired_nil = desireds.as_ref().is_some_and(|(_, _, nil)| *nil) && result_nil;
                if desired_nil && !target_nil || mixed && !has_children(merged.desired) {
                    let children: Vec<String> = map
                        .iter()
                        .filter(|(key, value)| is_child(key, value))
                        .map(|(key, _)| key.clone())
                        .collect();
                    map.retain(|key, value| !is_child(key, value));
                    if desired_nil && !children.is_empty() {
                        warn(WarningKind::XmlNilDropsContent { children });
                    }
                } else if mixed {
                    map.shift_remove(TEXT_KEY);
                }
                if desired_nil && map.contains_key(TEXT_KEY) {
                    if options.prune {
                        map.shift_remove(TEXT_KEY);
                        warn(WarningKind::XmlNilDropsContent {
                            children: Vec::new(),
                        });
                    } else {
                        warn(WarningKind::XmlNilKept);
                    }
                }
                if let (Some((key, _, true)), None) = (&targets, &desireds) {
                    if has_content(merged.desired) {
                        if options.prune {
                            map.shift_remove(key);
                            warn(WarningKind::XmlNilCleared);
                        } else {
                            warn(WarningKind::XmlNilKept);
                        }
                    }
                }
            }
            (target_scope, desired_scope, result_scope)
        },
    );
    warnings.extend(more.into_iter().map(|(what, more)| Warning {
        path: DiagnosticPath::new(),
        kind: WarningKind::MoreAlike { more, what },
    }));
    warnings
}

/// `result`, or, when it holds no root element and `document` does, that root
/// emptied: a document needs one, so a write keeps it.
fn with_root_kept(document: &Node<XmlLeaf>, result: &Node<XmlLeaf>) -> Node<XmlLeaf> {
    match (result.as_map(), root_name(document)) {
        (Some(map), Some(name)) if root_name(result).is_none() => {
            let mut kept = map.clone();
            kept.insert(name.to_owned(), Node::Leaf(XmlLeaf(String::new())));
            Node::Map(kept)
        }
        _ => result.clone(),
    }
}

/// The declaration a document config-graft writes from nothing opens with.
const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";

/// The declaration a new document opens with when it holds a control character
/// only XML 1.1 allows (see [`needs_1_1`]).
const DECLARATION_1_1: &str = "<?xml version=\"1.1\" encoding=\"UTF-8\"?>\n";

/// Whether `node` holds a control character XML 1.0 forbids and 1.1 allows as
/// a reference, which only a 1.1 input can have given it.
fn needs_1_1(node: &Node<XmlLeaf>) -> bool {
    match node {
        Node::Leaf(XmlLeaf(text)) => text.chars().any(|c| {
            let code = u32::from(c);
            is_xml_char(code, Version::V1_1) && !is_xml_char(code, Version::V1_0)
        }),
        Node::Map(map) => map.values().any(needs_1_1),
        Node::Array(items) => items.iter().any(needs_1_1),
    }
}

/// Whitespace as XML defines it: space, tab, line feed and carriage return.
pub(super) fn is_xml_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

/// Whitespace inside a tag the parser accepted: XML's, and the two line ends
/// XML 1.1 adds, NEL and U+2028, which the parser is given as spaces. A 1.0
/// document holding either inside a tag is refused before this reads it.
fn is_tag_space(c: char) -> bool {
    is_xml_space(c) || matches!(c, NEL | LINE_SEPARATOR)
}

/// NEXT LINE, a line end in XML 1.1 and an ordinary character in 1.0.
const NEL: char = '\u{85}';

/// LINE SEPARATOR, a line end in XML 1.1 and an ordinary character in 1.0.
const LINE_SEPARATOR: char = '\u{2028}';

/// Which XML a document is written in: 1.1 when its declaration says so, and
/// 1.0 otherwise, as a 1.0 processor reads any other `1.x`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Version {
    V1_0,
    V1_1,
}

/// A document as config-graft reads it. The parser implements XML 1.0, so a
/// 1.1 document is given to it with what 1.1 reads differently made into what
/// 1.0 reads alike, byte for byte the same length, so every range the parser
/// reports is a range of `text`: a NEL or U+2028 becomes spaces, and a
/// character reference to a control character 1.0 forbids becomes one to a
/// tab. Text and attribute values are then read from `text` itself, by
/// [`decode_content`] and [`attribute_value`], which apply 1.1's rules. What
/// the parser alone compares is compared as it was given: two namespace names
/// differing only in which such control character they reference are one name
/// to it, so attributes they qualify alike are refused as a repeat.
pub(super) struct Source<'t> {
    pub(super) text: &'t str,
    input: Cow<'t, str>,
    pub(super) version: Version,
    has_doctype: bool,
    pub(super) doctype: Option<Doctype>,
}

impl<'t> Source<'t> {
    /// `text`'s source, or why its prolog or, for XML 1.1, its characters are
    /// refused before the parser sees them.
    pub(super) fn of(text: &'t str) -> Result<Source<'t>, ParseFailure> {
        let Prolog {
            has_doctype,
            doctype,
            version,
        } = scan_prolog(text)?;
        let input = match version {
            Version::V1_0 => Cow::Borrowed(text),
            Version::V1_1 => Cow::Owned(input_1_1(text)?),
        };
        Ok(Source {
            text,
            input,
            version,
            has_doctype,
            doctype,
        })
    }

    /// The parsed document. Its ranges are ranges of `text`; what it reads as
    /// text and attribute values is not used.
    pub(super) fn document(&self) -> Result<roxmltree::Document<'_>, ParseFailure> {
        check_attribute_counts(&self.input)?;
        let options = roxmltree::ParsingOptions {
            allow_dtd: self.has_doctype,
            ..roxmltree::ParsingOptions::default()
        };
        roxmltree::Document::parse_with_options(&self.input, options)
            .map_err(|error| self.syntax(error))
    }

    /// A `roxmltree` error as a syntax failure at its line and column in
    /// `text`. The parser counts them in what it was given, where a 1.1
    /// document's NEL and U+2028 are spaces, so for one it is placed again.
    fn syntax(&self, error: roxmltree::Error) -> ParseFailure {
        if let roxmltree::Error::UnknownNamespace(..) = error {
            return ParseFailure::Unsupported(UNDECLARED_PREFIX);
        }
        let pos = error.pos();
        let message = match &error {
            // What stands where an entity's or a tag's name should may be text.
            roxmltree::Error::UnknownEntityReference(..) => "unknown entity reference".to_string(),
            roxmltree::Error::UnexpectedCloseTag(expected, ..) => {
                format!("expected the closing tag of '{expected}'")
            }
            error => error.to_string(),
        };
        let message = message
            .strip_suffix(&format!(" at {pos}"))
            .unwrap_or(&message);
        match self.version {
            Version::V1_0 => {
                ParseFailure::syntax_at_line(pos.row as usize, pos.col as usize, message)
            }
            Version::V1_1 => {
                let line_start: usize = self
                    .input
                    .split_inclusive('\n')
                    .take(pos.row.saturating_sub(1) as usize)
                    .map(str::len)
                    .sum();
                let at = self.input[line_start..]
                    .char_indices()
                    .nth(pos.col.saturating_sub(1) as usize)
                    .map_or(self.input.len(), |(offset, _)| line_start + offset);
                syntax_at(self.text, self.version, at, message)
            }
        }
    }
}

/// What a document using a namespace prefix it does not declare is refused as.
const UNDECLARED_PREFIX: &str = "a namespace prefix the document does not declare";

/// A syntax failure at byte `at` of `text`, at the line and column `version`
/// reads there: 1.1 also ends a line at a NEL or U+2028.
fn syntax_at(text: &str, version: Version, at: usize, message: impl fmt::Display) -> ParseFailure {
    if version == Version::V1_0 {
        return ParseFailure::syntax_at(text, at, message);
    }
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let (mut line, mut column) = (1, 1);
    for c in text[..at].chars() {
        if matches!(c, '\n' | NEL | LINE_SEPARATOR) {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    ParseFailure::syntax_at_line(line, column, message)
}

/// Refuses a start tag holding more than [`MAX_ATTRIBUTES`] attributes, or an
/// element with more than that many namespace declarations in scope, its own
/// and its ancestors', in one pass over `text` and before the parser, which
/// takes time quadratic in either. An attribute is counted by its `=` outside
/// quotes, and is a declaration when its name is `xmlns` or starts `xmlns:`;
/// comments, CDATA sections, processing instructions and declarations (to
/// their `>` outside quotes) are passed over, an end tag closes the element
/// the last start tag opened, and anything malformed is left to the parser.
fn check_attribute_counts(text: &str) -> Result<(), ParseFailure> {
    let mut rest = text;
    // The declarations each open element makes, outermost first, and their sum.
    let mut scopes: Vec<usize> = Vec::new();
    let mut in_scope = 0;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let skip_to = |closer: &str, rest: &mut &str| match rest.find(closer) {
            Some(end) => *rest = &rest[end + closer.len()..],
            None => *rest = "",
        };
        if rest.starts_with("!--") {
            skip_to("-->", &mut rest);
        } else if rest.starts_with("![CDATA[") {
            skip_to("]]>", &mut rest);
        } else if rest.starts_with('?') {
            skip_to("?>", &mut rest);
        } else if rest.starts_with('/') {
            skip_to(">", &mut rest);
            in_scope -= scopes.pop().unwrap_or(0);
        } else {
            let mut quote = None;
            let (mut attributes, mut declarations) = (0, 0);
            // Where the name being read starts, and the last one read, which
            // an `=` after whitespace belongs to.
            let (mut name_start, mut last_name) = (0, "");
            let mut end = rest.len();
            for (at, c) in rest.char_indices() {
                match (quote, c) {
                    (Some(open), _) if c == open => {
                        quote = None;
                        name_start = at + 1;
                    }
                    (Some(_), _) => {}
                    (None, '"' | '\'') => quote = Some(c),
                    (None, '=') => {
                        attributes += 1;
                        let name = Some(&rest[name_start..at]).filter(|n| !n.is_empty());
                        let name = name.unwrap_or(last_name);
                        if name == "xmlns" || name.starts_with("xmlns:") {
                            declarations += 1;
                        }
                        name_start = at + 1;
                    }
                    (None, '>') => {
                        end = at + 1;
                        break;
                    }
                    (None, c) if c.is_whitespace() => {
                        if name_start < at {
                            last_name = &rest[name_start..at];
                        }
                        name_start = at + c.len_utf8();
                    }
                    (None, _) => {}
                }
            }
            if !rest.starts_with('!') {
                if attributes > MAX_ATTRIBUTES {
                    return Err(ParseFailure::Unsupported(
                        "an element with more than 1024 attributes",
                    ));
                }
                if in_scope + declarations > MAX_ATTRIBUTES {
                    return Err(ParseFailure::Unsupported(
                        "an element with more than 1024 namespace declarations in scope",
                    ));
                }
                if !rest[..end].ends_with("/>") {
                    scopes.push(declarations);
                    in_scope += declarations;
                }
            }
            rest = &rest[end..];
        }
    }
    Ok(())
}

/// `text`, an XML 1.1 document, as the parser is given it (see [`Source`]).
/// Refuses a character 1.1 restricts to references, which may not appear
/// as itself.
fn input_1_1(text: &str) -> Result<String, ParseFailure> {
    let mut input = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let at = text.len() - rest.len();
        if matches!(c, '\u{7f}'..='\u{84}' | '\u{86}'..='\u{9f}') {
            return Err(syntax_at(
                text,
                Version::V1_1,
                at,
                format!(
                    "U+{:04X} may appear in XML 1.1 only as a character reference",
                    u32::from(c)
                ),
            ));
        }
        if matches!(c, NEL | LINE_SEPARATOR) {
            input.extend(std::iter::repeat_n(' ', c.len_utf8()));
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let restricted = rest
            .strip_prefix("&#")
            .and_then(character_reference)
            .filter(|&(code, _)| {
                is_xml_char(code, Version::V1_1) && !is_xml_char(code, Version::V1_0)
            });
        if let Some((_, length)) = restricted {
            let digits_at = if rest[2..].starts_with('x') { 3 } else { 2 };
            input.push_str(&rest[..digits_at]);
            input.extend(std::iter::repeat_n('0', length - digits_at));
            input.push_str("9;");
            rest = &rest[2 + length..];
            continue;
        }
        input.push(c);
        rest = &rest[c.len_utf8()..];
    }
    // Every range the parser reports is taken as a range of `text` (see
    // [`Source`]), so a substitution that changed a length would misplace them.
    debug_assert_eq!(input.len(), text.len());
    Ok(input)
}

/// What [`scan_prolog`] found ahead of the root element.
pub(super) struct Prolog {
    pub(super) has_doctype: bool,
    /// The DOCTYPE, when [`read_doctype`] could read it; the parser refuses one
    /// it cannot.
    pub(super) doctype: Option<Doctype>,
    pub(super) version: Version,
}

/// A document's DOCTYPE: where it stands in the text, `<!DOCTYPE` through
/// `>`, and the declaration as [`read_doctype`] normalizes it.
pub(super) struct Doctype {
    pub(super) span: std::ops::Range<usize>,
    pub(super) value: String,
}

/// Refuses what the prolog holds that config-graft does not read, before the
/// parser sees it, and says whether there is a DOCTYPE and which XML the
/// declaration names.
///
/// An internal DTD subset is refused: it is the only place an entity can be
/// declared, and an entity is how a small file expands into a large one. A
/// DOCTYPE naming only an external DTD is kept and never fetched, so the parser
/// knows only XML's own five entities and refuses any other reference. A
/// declared encoding other than UTF-8 is refused, since the bytes are read as
/// UTF-8 whatever the declaration says.
///
/// A malformed declaration or public identifier is refused here; anything
/// else malformed is passed over and left to the parser.
pub(super) fn scan_prolog(text: &str) -> Result<Prolog, ParseFailure> {
    let mut prolog = Prolog {
        has_doctype: false,
        doctype: None,
        version: Version::V1_0,
    };
    // Only the document's first characters can be its declaration.
    if text
        .strip_prefix("<?xml")
        .is_some_and(|after| after.starts_with(is_xml_space))
    {
        prolog.version = read_declaration(text)?;
    }
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(|c| is_space(c, prolog.version));
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                return Ok(prolog);
            };
            rest = &after[end + 2..];
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return Ok(prolog);
            };
            rest = &after[end + 3..];
        } else if let Some(after) = rest.strip_prefix("<!DOCTYPE") {
            let (name, has_subset) = scan_doctype(after, prolog.version);
            if name == "plist" {
                return Err(ParseFailure::Unsupported(PLIST));
            }
            if has_subset {
                return Err(ParseFailure::Unsupported("an internal DTD subset"));
            }
            check_public_id(text, after, prolog.version)?;
            prolog.has_doctype = true;
            prolog.doctype = read_doctype(text, after, prolog.version);
            return Ok(prolog);
        } else {
            return Ok(prolog);
        }
    }
}

/// Which XML the declaration that opens `text` names. Its settings are read as
/// XML 1.0 gives them, the parser checking none of their values: `version`,
/// then optionally `encoding` and `standalone`, in that order, each after
/// whitespace. An encoding other than UTF-8 is refused as unsupported, and a
/// version `1.` followed by digits other than `1.1` is read as 1.0, as an XML
/// 1.0 processor reads it.
fn read_declaration(text: &str) -> Result<Version, ParseFailure> {
    let Some(end) = text.find("?>") else {
        // Unclosed, which the parser refuses.
        return Ok(Version::V1_0);
    };
    let malformed = |at: usize, what: String| {
        ParseFailure::syntax_at(text, at, format!("the XML declaration {what}"))
    };
    // XML 1.1 forbids its line ends here: the declaration is read before the
    // version that makes them line ends is known.
    if let Some(at) = text[..end].find([NEL, LINE_SEPARATOR]) {
        return Err(malformed(at, "cannot hold a NEL or U+2028".into()));
    }
    let mut settings = Vec::new();
    let mut at = "<?xml".len();
    loop {
        let rest = text[at..end].trim_start_matches(is_xml_space);
        let name_at = end - rest.len();
        if rest.is_empty() {
            break;
        }
        if name_at == at {
            return Err(malformed(at, "needs whitespace before each setting".into()));
        }
        let name_len = rest
            .find(|c: char| is_xml_space(c) || c == '=')
            .unwrap_or(rest.len());
        let Some(value) = rest[name_len..]
            .trim_start_matches(is_xml_space)
            .strip_prefix('=')
            .map(|after| after.trim_start_matches(is_xml_space))
        else {
            return Err(malformed(name_at, "gives a setting without `=`".into()));
        };
        let value_at = end - value.len();
        let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            return Err(malformed(value_at, "gives a value without quotes".into()));
        };
        let Some(close) = value[1..].find(quote) else {
            return Err(malformed(value_at, "leaves a value unclosed".into()));
        };
        settings.push((&rest[..name_len], &value[1..=close], value_at));
        at = value_at + close + 2;
    }
    let mut settings = settings.into_iter();
    let mut next = settings.next();
    let Some(("version", version, version_at)) = next else {
        return Err(malformed(
            next.map_or(end, |(_, _, at)| at),
            "must give its version first".into(),
        ));
    };
    let Some(minor) = version
        .strip_prefix("1.")
        .filter(|minor| !minor.is_empty() && minor.bytes().all(|b| b.is_ascii_digit()))
    else {
        return Err(malformed(
            version_at,
            format!("names version `{version}`, not `1.` and digits"),
        ));
    };
    next = settings.next();
    if let Some(("encoding", encoding, at)) = next {
        let mut chars = encoding.chars();
        if !chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(malformed(
                at,
                format!("names encoding `{encoding}`, which is not an encoding name"),
            ));
        }
        if !encoding.eq_ignore_ascii_case("UTF-8") {
            return Err(ParseFailure::Unsupported(
                "a document declared in an encoding other than UTF-8",
            ));
        }
        next = settings.next();
    }
    if let Some(("standalone", standalone, at)) = next {
        if !matches!(standalone, "yes" | "no") {
            return Err(malformed(
                at,
                format!("gives standalone `{standalone}`, not `yes` or `no`"),
            ));
        }
        next = settings.next();
    }
    if let Some((name, _, at)) = next {
        return Err(malformed(
            at,
            format!("gives `{name}`, where only version, encoding and standalone may follow, in that order"),
        ));
    }
    Ok(if minor == "1" {
        Version::V1_1
    } else {
        Version::V1_0
    })
}

/// The DOCTYPE whose text after `<!DOCTYPE` is `after`, a suffix of `text`,
/// with no internal subset: its name, then `SYSTEM` and the system literal or
/// `PUBLIC` and both literals, one space apart, each literal in double quotes
/// unless it holds one, with its line ends read as `version` reads them and, in
/// a public identifier, each run of whitespace one space and none at either
/// end, as XML matches one. So two spellings of one declaration are one value.
/// `None` for one malformed, which the parser refuses.
fn read_doctype(text: &str, after: &str, version: Version) -> Option<Doctype> {
    /// The quoted literal `rest` opens with after whitespace, and what follows it.
    fn literal(rest: &str, version: Version) -> Option<(&str, &str)> {
        let quoted = rest.trim_start_matches(|c| is_space(c, version));
        if quoted.len() == rest.len() {
            return None;
        }
        let quote = quoted.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        quoted[1..].split_once(quote)
    }
    let space = |c| is_space(c, version);
    let quoted = |value: &str| {
        let mut lines_ended = String::with_capacity(value.len());
        let mut rest = value;
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            match line_end(c, rest, version) {
                Some(after) => {
                    lines_ended.push('\n');
                    rest = after;
                }
                None => lines_ended.push(c),
            }
        }
        let quote = if lines_ended.contains('"') { '\'' } else { '"' };
        format!("{quote}{lines_ended}{quote}")
    };
    let collapsed = |public: &str| {
        let words: Vec<&str> = public
            .split(|c| is_xml_space(c) || line_end(c, "", version).is_some())
            .filter(|word| !word.is_empty())
            .collect();
        words.join(" ")
    };
    let start = text.len() - after.len() - "<!DOCTYPE".len();
    let body = after.trim_start_matches(space);
    if body.len() == after.len() {
        return None;
    }
    let name_end = body.find(|c: char| space(c) || c == '>')?;
    let mut value = body[..name_end].to_owned();
    let mut rest = body[name_end..].trim_start_matches(space);
    if let Some(after_keyword) = rest.strip_prefix("SYSTEM") {
        let (system, after_literal) = literal(after_keyword, version)?;
        value = format!("{value} SYSTEM {}", quoted(system));
        rest = after_literal;
    } else if let Some(after_keyword) = rest.strip_prefix("PUBLIC") {
        let (public, after_public) = literal(after_keyword, version)?;
        let (system, after_literal) = literal(after_public, version)?;
        value = format!(
            "{value} PUBLIC {} {}",
            quoted(&collapsed(public)),
            quoted(system)
        );
        rest = after_literal;
    }
    let tail = rest.trim_start_matches(space).strip_prefix('>')?;
    Some(Doctype {
        span: start..text.len() - tail.len(),
        value,
    })
}

/// A DOCTYPE's name, and whether it opens an internal subset, from the text
/// after `<!DOCTYPE`. A `[` inside a quoted system or public literal is not one.
fn scan_doctype(after: &str, version: Version) -> (&str, bool) {
    let body = after.trim_start_matches(|c| is_space(c, version));
    let name_end = body
        .find(|c: char| is_space(c, version) || c == '[' || c == '>')
        .unwrap_or(body.len());
    let mut quote = None;
    for c in body[name_end..].chars() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[') => return (&body[..name_end], true),
            (None, '>') => break,
            (None, _) => {}
        }
    }
    (&body[..name_end], false)
}

/// Refuses a DOCTYPE's public identifier, from the text after `<!DOCTYPE`
/// (a suffix of `text`), holding a character a public identifier cannot: the
/// parser does not check them.
fn check_public_id(text: &str, after: &str, version: Version) -> Result<(), ParseFailure> {
    let space = |c| is_space(c, version);
    let body = after.trim_start_matches(space);
    let Some(id) = body
        .find(|c: char| space(c) || c == '>')
        .and_then(|name_end| {
            body[name_end..]
                .trim_start_matches(space)
                .strip_prefix("PUBLIC")
        })
        .map(|after| after.trim_start_matches(space))
    else {
        return Ok(());
    };
    let Some(quote) = id.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        return Ok(());
    };
    let literal = &id[1..];
    let literal = &literal[..literal.find(quote).unwrap_or(literal.len())];
    let is_pubid_char = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(c, ' ' | '\r' | '\n')
            || (version == Version::V1_1 && matches!(c, NEL | LINE_SEPARATOR))
            || "-'()+,./:=?;!*#@$_%".contains(c)
    };
    match literal.char_indices().find(|&(_, c)| !is_pubid_char(c)) {
        Some((at, c)) => Err(syntax_at(
            text,
            version,
            text.len() - id.len() + 1 + at,
            format!("a public identifier cannot hold `{c}`"),
        )),
        None => Ok(()),
    }
}

/// Refuses a processing instruction XML or its namespaces forbid but the
/// parser reads: one whose target holds a colon, and one whose target runs
/// into its content with no whitespace between. (The parser refuses a target
/// that is `xml` in any case itself.)
fn check_processing_instructions(
    text: &str,
    document: &roxmltree::Document<'_>,
    version: Version,
) -> Result<(), ParseFailure> {
    for node in document.descendants() {
        let Some(instruction) = node.pi() else {
            continue;
        };
        let start = node.range().start;
        let after_target = &text[start + "<?".len() + instruction.target.len()..];
        let refusal = if instruction.target.contains(':') {
            "the target of a processing instruction cannot hold a colon"
        } else if !after_target.starts_with("?>")
            && !after_target.starts_with(|c| is_space(c, version))
        {
            "the target of a processing instruction needs whitespace after it"
        } else {
            continue;
        };
        return Err(syntax_at(text, version, start, refusal));
    }
    Ok(())
}

/// Whether `c` is whitespace in markup under `version`.
pub(super) fn is_space(c: char, version: Version) -> bool {
    match version {
        Version::V1_0 => is_xml_space(c),
        Version::V1_1 => is_tag_space(c),
    }
}

/// Refuses what the namespaces recommendation forbids in `element`'s start tag
/// and the parser reads: a name with a colon anywhere but between a prefix and
/// a local name, a declaration of the `xmlns` prefix, and a prefix declared
/// empty, which XML 1.0's namespaces cannot do and 1.1's take as undeclaring
/// it, so that a name using it has no namespace to be in.
fn check_names(
    source: &Source<'_>,
    element: roxmltree::Node<'_, '_>,
    tag: &StartTag<'_>,
) -> Result<(), ParseFailure> {
    let text = source.text;
    let element_at = element.range().start;
    let name_at = |attribute: &WrittenAttribute<'_>| {
        let spelled = &text[attribute.span.clone()];
        attribute.span.start + spelled.len()
            - spelled
                .trim_start_matches(|c| is_space(c, source.version))
                .len()
    };
    let names = std::iter::once((tag.name, element_at + 1)).chain(
        tag.attributes
            .iter()
            .map(|attribute| (attribute.name, name_at(attribute))),
    );
    for (name, at) in names {
        let parts = name.split(':').collect::<Vec<_>>();
        if parts.len() > 2 || parts.iter().any(|part| part.is_empty()) {
            return Err(syntax_at(
                text,
                source.version,
                at,
                format!("`{name}` is not a namespace name: a colon can only separate a prefix from a local name"),
            ));
        }
    }
    for attribute in &tag.attributes {
        let Some(prefix) = attribute.name.strip_prefix("xmlns:") else {
            continue;
        };
        if prefix == "xmlns" {
            return Err(syntax_at(
                text,
                source.version,
                name_at(attribute),
                "the `xmlns` prefix cannot be declared",
            ));
        }
        if attribute.value.is_empty() && source.version == Version::V1_0 {
            return Err(syntax_at(
                text,
                source.version,
                name_at(attribute),
                format!("XML 1.0 cannot undeclare the namespace prefix `{prefix}`"),
            ));
        }
    }
    let prefixes = std::iter::once(tag.name)
        .chain(
            tag.attributes
                .iter()
                .map(|attribute| attribute.name)
                .filter(|name| !name.starts_with("xmlns:")),
        )
        .filter_map(|name| name.split_once(':').map(|(prefix, _)| prefix));
    for prefix in prefixes {
        if prefix != "xml" && element.lookup_namespace_uri(Some(prefix)) == Some("") {
            return Err(ParseFailure::Unsupported(UNDECLARED_PREFIX));
        }
    }
    Ok(())
}

/// `version`'s `Char`: 1.1 adds the control characters 1.0 forbids, except
/// NUL; a document may hold them only as references.
fn is_xml_char(code: u32, version: Version) -> bool {
    match code {
        0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF => true,
        0x1..=0x1F => version == Version::V1_1,
        _ => false,
    }
}

/// The code point a character reference names, and how much of
/// `after_hash`, the text after its `&#`, it takes up to and including its
/// `;`. `None` unless it is written as XML writes one, decimal digits or `x`
/// and hex digits, or when the number does not fit a `u32`.
fn character_reference(after_hash: &str) -> Option<(u32, usize)> {
    let (radix, number) = match after_hash.strip_prefix('x') {
        Some(hex) => (16, hex),
        None => (10, after_hash),
    };
    let digits = number.len() - number.trim_start_matches(|c: char| c.is_digit(radix)).len();
    if digits == 0 || !number[digits..].starts_with(';') {
        return None;
    }
    let code = u32::from_str_radix(&number[..digits], radix).ok()?;
    Some((code, after_hash.len() - number.len() + digits + 1))
}

/// Refuses elements nested deeper than [`MAX_ELEMENT_DEPTH`], before anything
/// recurses over them. The parser builds an arena rather than a tree of boxes,
/// so neither it nor dropping its document recurses.
fn check_depth(root: roxmltree::Node<'_, '_>) -> Result<(), ParseFailure> {
    let mut stack = vec![(root, 1)];
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_ELEMENT_DEPTH {
            return Err(ParseFailure::TooDeep);
        }
        stack.extend(
            node.children()
                .filter(roxmltree::Node::is_element)
                .map(|child| (child, depth + 1)),
        );
    }
    Ok(())
}

/// An element's name as its start tag spells it, prefix included.
pub(super) fn written_name<'t>(text: &'t str, element: roxmltree::Node<'_, '_>) -> &'t str {
    let tag = &text[element.range().start + 1..];
    let end = tag
        .find(|c: char| is_tag_space(c) || c == '/' || c == '>')
        .unwrap_or(tag.len());
    &tag[..end]
}

/// An element's start tag taken apart, with the byte offsets in the document
/// text an edit needs. The parser has already accepted the tag, so this only
/// takes it apart.
pub(super) struct StartTag<'input> {
    pub(super) name: &'input str,
    /// In the order the tag gives them, namespace declarations included.
    pub(super) attributes: Vec<WrittenAttribute<'input>>,
    /// Just past the last attribute's closing quote, or the name with none:
    /// where a new attribute goes.
    pub(super) attributes_end: usize,
    /// Just past the tag's closing `>`.
    pub(super) end: usize,
    /// Whether the tag closes with `/>`, holding no content.
    pub(super) self_closing: bool,
}

/// One attribute as its start tag spells it.
pub(super) struct WrittenAttribute<'input> {
    pub(super) name: &'input str,
    /// The value as XML reads it.
    pub(super) value: String,
    /// From the whitespace before the name through the closing quote.
    pub(super) span: std::ops::Range<usize>,
    /// Between the quotes.
    pub(super) value_span: std::ops::Range<usize>,
    pub(super) quote: char,
}

/// `element`'s start tag in `text`, its attribute values read as `version`
/// reads them.
pub(super) fn start_tag<'t>(
    text: &'t str,
    version: Version,
    element: roxmltree::Node<'_, '_>,
) -> Result<StartTag<'t>, ParseFailure> {
    let unreadable = || ParseFailure::syntax("a start tag config-graft could not take apart");
    let name = written_name(text, element);
    let mut position = element.range().start + 1 + name.len();
    let mut attributes_end = position;
    let mut attributes = Vec::new();
    loop {
        let rest = &text[position..];
        let trimmed = rest.trim_start_matches(is_tag_space);
        let at = position + rest.len() - trimmed.len();
        if let Some(after) = trimmed.strip_prefix("/>") {
            let end = text.len() - after.len();
            return Ok(StartTag {
                name,
                attributes,
                attributes_end,
                end,
                self_closing: true,
            });
        }
        if trimmed.starts_with('>') {
            return Ok(StartTag {
                name,
                attributes,
                attributes_end,
                end: at + 1,
                self_closing: false,
            });
        }
        let (attribute, after) = trimmed.split_once('=').ok_or_else(unreadable)?;
        let after_equals = after.trim_start_matches(is_tag_space);
        let quote = after_equals
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\''))
            .ok_or_else(unreadable)?;
        let value_start = text.len() - after_equals.len() + 1;
        let (raw, _) = text[value_start..]
            .split_once(quote)
            .ok_or_else(unreadable)?;
        let value_end = value_start + raw.len();
        attributes.push(WrittenAttribute {
            name: attribute.trim_end_matches(is_tag_space),
            value: attribute_value(raw, version).ok_or_else(unreadable)?,
            span: position..value_end + 1,
            value_span: value_start..value_end,
            quote,
        });
        position = value_end + 1;
        attributes_end = position;
    }
}

/// An attribute value as `version` reads it: every line end and tab a space
/// (a CRLF one space, and in XML 1.1 a CR NEL too), and every reference
/// resolved, a character reference to a whitespace character included as that
/// character.
fn attribute_value(raw: &str, version: Version) -> Option<String> {
    let mut value = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '\r' | '\n' | '\t' | NEL | LINE_SEPARATOR => {
                if let Some(after) = line_end(c, rest, version) {
                    rest = after;
                    value.push(' ');
                } else if c == '\t' {
                    value.push(' ');
                } else {
                    value.push(c);
                }
            }
            '&' => {
                let (resolved, after) = resolve_reference(rest)?;
                value.push(resolved);
                rest = after;
            }
            c => value.push(c),
        }
    }
    Some(value)
}

/// The character the reference opening `after_ampersand`, the text after its
/// `&`, stands for, and the text after its `;`: one of XML's five predefined
/// entities, or a character reference.
fn resolve_reference(after_ampersand: &str) -> Option<(char, &str)> {
    if let Some(after_hash) = after_ampersand.strip_prefix('#') {
        let (code, length) = character_reference(after_hash)?;
        return Some((char::from_u32(code)?, &after_hash[length..]));
    }
    let (name, after) = after_ampersand.split_once(';')?;
    let resolved = match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "apos" => '\'',
        "quot" => '"',
        _ => return None,
    };
    Some((resolved, after))
}

/// Whether `c`, followed by `rest`, ends a line as `version` reads it, and if
/// so what follows the line end: a CR takes the LF after it, and in XML 1.1 the
/// NEL after it too, and 1.1 also ends a line at a NEL or U+2028.
pub(super) fn line_end(c: char, rest: &str, version: Version) -> Option<&str> {
    match c {
        '\r' => Some(match version {
            Version::V1_0 => rest.strip_prefix('\n').unwrap_or(rest),
            Version::V1_1 => rest
                .strip_prefix('\n')
                .or_else(|| rest.strip_prefix(NEL))
                .unwrap_or(rest),
        }),
        '\n' => Some(rest),
        NEL | LINE_SEPARATOR if version == Version::V1_1 => Some(rest),
        _ => None,
    }
}

/// Appends to `out` the text `raw`, a stretch of content between markup the
/// parser reported, holds as `version` reads it: each line end a line feed,
/// each reference resolved and each CDATA section's text taken as written.
/// The parser has already accepted `raw`, so every `&` starts a reference and
/// every `<` a CDATA section; `None` for a reference this cannot resolve.
fn decode_content(raw: &str, version: Version, out: &mut String) -> Option<()> {
    let mut rest = raw;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if let Some(after) = line_end(c, rest, version) {
            out.push('\n');
            rest = after;
        } else if c == '&' {
            let (resolved, after) = resolve_reference(rest)?;
            out.push(resolved);
            rest = after;
        } else if let Some(section) = (c == '<').then(|| rest.strip_prefix("![CDATA[")).flatten() {
            let (cdata, after) = section.split_once("]]>").unwrap_or((section, ""));
            decode_cdata(cdata, version, out);
            rest = after;
        } else {
            out.push(c);
        }
    }
    Some(())
}

/// A CDATA section's text as `version` reads it: as written, but for its line
/// ends.
fn decode_cdata(raw: &str, version: Version, out: &mut String) {
    let mut rest = raw;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match line_end(c, rest, version) {
            Some(after) => {
                out.push('\n');
                rest = after;
            }
            None => out.push(c),
        }
    }
}

/// Empties the whitespace in an element's text that only lays out a comment or
/// processing instruction at either edge of it, given the raw text between
/// them as `gaps` (one more than there are comments and instructions, which
/// the element holds with no child element). That is the whitespace before the
/// text's first character when a comment or instruction comes before it and
/// that whitespace spans lines, and all of it after the text's last character,
/// on one line or not: a comment on a line of its own above or below the text,
/// as `pkgs.formats.xml` writes a `#comment` beside `#text`, is no part of the
/// value, as a child element on one would not be, and that generator indents
/// the end tag on the text's own line. Leading whitespace on one line stays a
/// value, as does whitespace between two runs of text, and an element holding
/// only comments and whitespace spanning lines holds the empty string.
fn drop_edge_layout(gaps: &mut [&str], version: Version) {
    let is_blank = |gap: &str| gap.chars().all(|c| is_space(c, version));
    let spans_lines = |run: &[&str]| {
        run.iter().any(|gap| {
            gap.contains(['\n', '\r'])
                || (version == Version::V1_1 && gap.contains([NEL, LINE_SEPARATOR]))
        })
    };
    let (Some(first), Some(last)) = (
        gaps.iter().position(|gap| !is_blank(gap)),
        gaps.iter().rposition(|gap| !is_blank(gap)),
    ) else {
        if gaps.len() > 1 && spans_lines(gaps) {
            gaps.fill("");
        }
        return;
    };
    if first > 0 {
        let text = gaps[first].trim_start_matches(|c| is_space(c, version));
        let lead = &gaps[first][..gaps[first].len() - text.len()];
        if spans_lines(&gaps[..first]) || spans_lines(&[lead]) {
            gaps[..first].fill("");
            gaps[first] = text;
        }
    }
    if gaps.len() > 1 {
        gaps[last + 1..].fill("");
        gaps[last] = gaps[last].trim_end_matches(|c| is_space(c, version));
    }
}

/// An element as a node: a leaf when it has only text, a map otherwise.
fn decode_element(
    source: &Source<'_>,
    element: roxmltree::Node<'_, '_>,
) -> Result<Node<XmlLeaf>, ParseFailure> {
    let text = source.text;
    let tag = start_tag(text, source.version, element)?;
    check_names(source, element, &tag)?;
    let attributes = tag.attributes;
    let mut children: IndexMap<&str, Vec<Node<XmlLeaf>>> = IndexMap::new();
    // The raw content between the tags, comments, processing instructions and
    // child elements.
    let mut gaps = Vec::new();
    let mut cursor = tag.end;
    for child in element.children().filter(|child| !child.is_text()) {
        let range = child.range();
        gaps.push(&text[cursor..range.start]);
        cursor = range.end;
        if child.is_element() {
            children
                .entry(written_name(text, child))
                .or_default()
                .push(decode_element(source, child)?);
        }
    }
    if !tag.self_closing {
        let end_tag = text[..element.range().end]
            .rfind("</")
            .filter(|&at| at >= cursor)
            .ok_or_else(|| ParseFailure::syntax("an element config-graft could not take apart"))?;
        gaps.push(&text[cursor..end_tag]);
    }
    if children.is_empty() {
        drop_edge_layout(&mut gaps, source.version);
    }
    let mut content = String::new();
    for gap in gaps {
        decode_content(gap, source.version, &mut content)
            .ok_or_else(|| ParseFailure::syntax("a reference config-graft could not resolve"))?;
    }
    if children.is_empty() && attributes.is_empty() {
        return Ok(Node::Leaf(XmlLeaf(content)));
    }
    if !children.is_empty() && !content.chars().all(is_xml_space) {
        return Err(ParseFailure::Unsupported(
            "text beside child elements (mixed content)",
        ));
    }
    let mut map = IndexMap::with_capacity(attributes.len() + children.len() + 1);
    for WrittenAttribute { name, value, .. } in attributes {
        map.insert(
            format!("{ATTRIBUTE_PREFIX}{name}"),
            Node::Leaf(XmlLeaf(value)),
        );
    }
    if children.is_empty() && !content.is_empty() {
        map.insert(TEXT_KEY.to_owned(), Node::Leaf(XmlLeaf(content)));
    }
    for (name, elements) in children {
        let node = match <[_; 1]>::try_from(elements) {
            Ok([element]) => element,
            Err(elements) => Node::Array(elements),
        };
        map.insert(name.to_owned(), node);
    }
    Ok(Node::Map(map))
}

/// The root element's name: a document's one key beside its DOCTYPE, if it
/// has one.
fn root_name(document: &Node<XmlLeaf>) -> Option<&str> {
    document
        .as_map()
        .and_then(|map| map.keys().find(|key| !is_value_key(key)))
        .map(String::as_str)
}

/// Whether `key` names an attribute, an element's text or the document's
/// DOCTYPE rather than a child element, which is never a list or a map.
fn is_value_key(key: &str) -> bool {
    key.starts_with(ATTRIBUTE_PREFIX) || key == TEXT_KEY || key == DOCTYPE_KEY
}

/// What the inputs together say about one element path, an array's elements
/// sharing their array's path, and about the paths below it.
#[derive(Default)]
struct Shape {
    /// A list: repeated in TARGET or DESIRED, or made one by `--list` or, in
    /// [`Shape::list_keyed`], by BASE or a `--merge-key`.
    listed: bool,
    /// Repeated in BASE, which makes it a list, unless it is on the way to a nested
    /// field the merge tries or uses to match the records of a list above.
    repeated_in_base: bool,
    /// On the way to the nested field a `--merge-key` matches the records of a list
    /// above by, so neither BASE nor a `--merge-key` makes it a list.
    single: bool,
    /// Some input holds an element with attributes or children here, or the merge
    /// matches the records of a list above by this element's `#text`, or tries it
    /// before the field it matches them by.
    mapped: bool,
    /// TARGET or DESIRED holds an element with attributes or children here. Without
    /// one, the elements of a list here are plain values, not records.
    mapped_without_base: bool,
    /// Which `--merge-key` fields TARGET's and DESIRED's elements here carry,
    /// one entry per distinct combination, each a flag per field in the order
    /// `Xml::unify` lists them.
    carried: HashSet<Box<[bool]>>,
    /// DESIRED holds an element here.
    in_desired: bool,
    /// BASE holds an element here.
    in_base: bool,
    /// The child elements any input holds, by name, in the order the inputs
    /// first hold them, so what is written from them comes out in that order.
    children: IndexMap<String, Shape>,
}

impl Shape {
    fn observe(&mut self, node: &Node<XmlLeaf>, fields: Option<&[&ManagedPath]>, input: Input) {
        let Node::Map(map) = node else {
            return;
        };
        for (key, value) in map {
            if is_value_key(key) {
                continue;
            }
            let child = self.children.entry(key.clone()).or_default();
            match value {
                Node::Array(elements) => {
                    match input {
                        Input::Base => child.repeated_in_base = true,
                        Input::Target | Input::Desired => child.listed = true,
                    }
                    for element in elements {
                        child.observe_element(element, fields, input);
                    }
                }
                element => child.observe_element(element, fields, input),
            }
        }
    }

    /// Notes `element`, one held at this path, and what is below it. With no
    /// `fields`, as for BASE, it says nothing about keying.
    fn observe_element(
        &mut self,
        element: &Node<XmlLeaf>,
        fields: Option<&[&ManagedPath]>,
        input: Input,
    ) {
        match input {
            Input::Target => {}
            Input::Desired => self.in_desired = true,
            Input::Base => self.in_base = true,
        }
        if let Some(fields) = fields {
            let carried = fields
                .iter()
                .map(|field| may_carry(element, field))
                .collect();
            self.carried.insert(carried);
        }
        if element.is_map() {
            self.mapped = true;
            self.mapped_without_base |= input != Input::Base;
            self.observe(element, fields, input);
        }
    }

    /// Whether every element TARGET and DESIRED hold here carries one of
    /// `candidates`, as the merge asks of a list it keys. `fields` is the order
    /// the flags in `carried` follow.
    fn carries(&self, candidates: &[ManagedPath], fields: &[&ManagedPath]) -> bool {
        !self.carried.is_empty()
            && self
                .carried
                .iter()
                .all(|carried| self.key_of(carried, candidates, fields).is_some())
    }

    /// The candidate the merge would match an element here by, given the flags in
    /// `carried` of the fields it may carry: the first it does once the inputs are
    /// unified. One reached through a list it does not, since the merge does not look
    /// inside one. The `#text` of a nested element it does whether or not any input
    /// gives that element attributes, since [`Shape::shape_for_keys`] makes it a map.
    /// Elements that are only text themselves in TARGET and DESIRED it matches by
    /// none, whatever BASE holds: they are plain values, not records.
    fn key_of<'k>(
        &self,
        carried: &[bool],
        candidates: &'k [ManagedPath],
        fields: &[&ManagedPath],
    ) -> Option<&'k ManagedPath> {
        candidates.iter().find(|candidate| {
            let held = |(field, &held): (&&ManagedPath, &bool)| held && field == candidate;
            fields.iter().zip(carried).any(held)
                && !(1..candidate.len())
                    .any(|n| self.at(&candidate[..n]).is_some_and(|step| step.listed))
                && self.mapped_without_base
        })
    }

    /// Shapes what is below these elements, held in lists, so that the merge finds the
    /// fields it matches any of those lists by. Each element on the way to one stays
    /// one element: as a list, the merge could not reach the field. Nor does BASE
    /// repeating one on the way to a candidate the merge tries before the field make it
    /// a list, or one record of BASE's would change what the others are found by. And
    /// one whose `#text` is the field, or such a candidate, is a map in every input:
    /// were it one only while some input gives it attributes, a run that removed the
    /// last of them would change what the next matches by, and BASE's record would be
    /// found by another field than the one it carries.
    fn shape_for_keys(&mut self, candidates: &[ManagedPath], fields: &[&ManagedPath]) {
        let keys: Vec<&ManagedPath> = self
            .carried
            .iter()
            .filter_map(|carried| self.key_of(carried, candidates, fields))
            .collect();
        let tried = candidates
            .iter()
            .rposition(|candidate| keys.contains(&candidate))
            .map_or(0, |last| last + 1);
        for candidate in &candidates[..tried] {
            if let Some(holder) = text_holder(candidate).and_then(|above| self.at_mut(above)) {
                holder.mapped = true;
            }
            for n in 1..candidate.len() {
                if let Some(step) = self.at_mut(&candidate[..n]) {
                    step.repeated_in_base = false;
                    step.single |= keys.contains(&candidate);
                }
            }
        }
    }

    /// Marks as a list each child path where the merge would key one: every
    /// element there carries one of the fields of the scoped `--merge-key` naming
    /// it, from the root or from the nearest list above it, or of the global one
    /// where no scope does. Marks each BASE repeats too: every other list is marked
    /// already. An element on the way to a nested field that can key a list here is
    /// made none, by either. The merge reconciles a matched record as a document of its
    /// own, so a scope inside one starts at the record, as the engine reads it, and
    /// `scope` is this element's path counted that way. A scope that leaves a lone
    /// element unkeyed is noted in `rules` to be reported, where the merge reaches it
    /// at all: `merged_inside` says whether the merge recurses into these elements, as
    /// it does from the root and into a keyed list's records.
    fn list_keyed(
        &mut self,
        rules: &mut KeyedLists<'_>,
        scope: &mut ManagedPath,
        merged_inside: bool,
    ) {
        for (key, child) in &mut self.children {
            scope.push(key.clone());
            let keyed = rules
                .merge_keys
                .keyed_by(scope, |candidates| {
                    !child.single && child.carries(candidates, rules.fields)
                })
                .is_some();
            child.listed |= keyed || child.repeated_in_base;
            // Even where not `keyed`: the merge keys each list by its own elements, and
            // the one that lacks the field may be in another list.
            if child.listed {
                child.shape_for_keys(rules.merge_keys.candidates(scope), rules.fields);
            }
            // Only a lone element the merge would reach is merged field by field;
            // a list, or one inside a list compared whole, is not.
            if merged_inside && !child.listed && !child.single && !child.carried.is_empty() {
                if let Some(given) = rules.merge_keys.scope_as_given(scope) {
                    let candidates = rules.merge_keys.candidates(scope);
                    let fields = candidates.iter().map(|field| field.to_vec()).collect();
                    rules.unkeyed_scopes.insert(given.to_owned(), fields);
                }
            }
            if child.listed {
                child.list_keyed(rules, &mut ManagedPath::new(), keyed);
            } else {
                child.list_keyed(rules, scope, merged_inside);
            }
            scope.pop();
        }
    }

    /// The shape at `path` below this one, if any input holds an element there.
    fn at(&self, path: &[String]) -> Option<&Shape> {
        path.iter()
            .try_fold(self, |shape, key| shape.children.get(key))
    }

    fn at_mut(&mut self, path: &[String]) -> Option<&mut Shape> {
        path.iter()
            .try_fold(self, |shape, key| shape.children.get_mut(key))
    }

    /// Wraps a single element where the path is a list, and gives an element the
    /// form a map takes where some input holds a map there. `scope` is the
    /// prefixes in scope at `node`, its own declarations included.
    fn reshape(&self, node: &mut Node<XmlLeaf>, role: Role, in_list: bool, scope: &Prefixes) {
        let nil = scope.nil(node).is_some_and(|(_, _, nil)| nil);
        let Node::Map(map) = node else {
            return;
        };
        for (key, value) in map.iter_mut() {
            if is_value_key(key) {
                continue;
            }
            let Some(child) = self.children.get(key) else {
                continue;
            };
            if child.listed && !matches!(value, Node::Array(_)) {
                let element = std::mem::replace(value, Node::Array(Vec::new()));
                *value = Node::Array(vec![element]);
            }
            match value {
                Node::Array(elements) => {
                    for element in elements {
                        child.reshape_element(element, role, true, scope);
                    }
                }
                element => child.reshape_element(element, role, in_list, scope),
            }
        }
        if role == Role::Target && !in_list && !nil && !map.contains_key(TEXT_KEY) {
            for (name, child) in &self.children {
                if child.listed && child.in_desired && child.in_base && !map.contains_key(name) {
                    map.insert(name.clone(), Node::Array(Vec::new()));
                }
            }
        }
    }

    /// Lifts text to `#text` where another input holds a map. Where one does,
    /// whitespace across lines is the layout of an element written empty that
    /// way (`<plugins>` and `</plugins>` on two lines, or `<i k="1">` and `</i>`),
    /// as it is beside children, and is dropped, in every input alike: dropped
    /// from one and kept in another, two copies of one record would differ, and
    /// a list would keep both. Whitespace on one line (`<sep> </sep>`) is a value.
    /// A list whose only maps are BASE's is left as text: as maps, its elements could
    /// be matched by a `--merge-key` until BASE no longer holds one.
    fn reshape_element(
        &self,
        element: &mut Node<XmlLeaf>,
        role: Role,
        in_list: bool,
        scope: &Prefixes,
    ) {
        if self.mapped && (self.mapped_without_base || !self.listed) {
            match element {
                Node::Leaf(XmlLeaf(text)) => {
                    let text = std::mem::take(text);
                    let mut map = IndexMap::new();
                    if !text.is_empty() && !is_line_layout(&text) {
                        map.insert(TEXT_KEY.to_owned(), Node::Leaf(XmlLeaf(text)));
                    }
                    *element = Node::Map(map);
                }
                Node::Map(map) if matches!(map.get(TEXT_KEY), Some(Node::Leaf(XmlLeaf(text))) if is_line_layout(text)) =>
                {
                    map.shift_remove(TEXT_KEY);
                }
                _ => {}
            }
        }
        let scope = scope.within(element);
        self.reshape(element, role, in_list, &scope);
    }
}

/// The path of the element whose text `field` names, when it ends in `#text`.
fn text_holder(field: &[String]) -> Option<&[String]> {
    field
        .split_last()
        .and_then(|(last, above)| (last == TEXT_KEY).then_some(above))
}

/// Whether `element` holds `field`, or text [`Shape::reshape_element`] would make
/// the `#text` it names.
fn may_carry(element: &Node<XmlLeaf>, field: &[String]) -> bool {
    let Some(above) = text_holder(field) else {
        return element.get_path(field).is_some();
    };
    let text = element.get_path(field).or_else(|| element.get_path(above));
    matches!(text, Some(Node::Leaf(XmlLeaf(text))) if !text.is_empty() && !is_line_layout(text))
}

/// What decides which paths [`Shape::list_keyed`] makes lists, and the scopes
/// it found an element at that carries none of their fields.
struct KeyedLists<'a> {
    merge_keys: &'a MergeKeys,
    /// Every `--merge-key` field, in the order `Shape::carried` follows.
    fields: &'a [&'a ManagedPath],
    /// Scopes, as the user wrote them, that some element they name lacks the
    /// field of, so the merge will not key them, with those fields.
    unkeyed_scopes: BTreeMap<String, Vec<Vec<String>>>,
}

/// Which input [`Shape::observe`] is noting.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Target,
    Desired,
    Base,
}

/// Which input [`Shape::reshape`] is shaping.
///
/// TARGET's element that holds no element of a name DESIRED and BASE both hold
/// as a list holds an empty list of it, which is how the writer writes one. Read
/// as absent, a list the merge emptied would be added back from DESIRED on the
/// next run. Only there does an empty list merge differently from no list: where
/// DESIRED lacks the name, one would only keep its element from being pruned
/// when emptied, and where BASE lacks it, merging it with DESIRED gives DESIRED.
/// DESIRED's and BASE's are left absent: an empty list there would manage, and
/// prune, a list they never named. Only outside any list, though: the merge
/// compares a list's elements whole, so a record of TARGET's given a list its
/// copies in DESIRED and BASE lack would differ from them, be kept beside
/// DESIRED's and never be pruned. Inside a record, the run after one that
/// empties a list adds DESIRED's elements back, and the run after that changes
/// nothing. Nor where TARGET's element holds text or is `xsi:nil`: the app wrote
/// text or nil there, not an emptied list, and DESIRED's children replace it (see
/// [`settle_content`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Target,
    Declared,
}

/// Whether `text` is whitespace that spans lines: an element written empty across
/// lines, beside child elements or attributes, rather than a value.
fn is_line_layout(text: &str) -> bool {
    text.contains(['\n', '\r']) && text.chars().all(is_xml_space)
}

/// Whether `text` is an element's text of only whitespace, which beside child
/// elements is layout rather than a value.
fn is_layout(text: Option<&Node<XmlLeaf>>) -> bool {
    matches!(text, Some(Node::Leaf(XmlLeaf(text))) if text.chars().all(is_xml_space))
}

/// The XML Schema instance namespace, whose `nil` attribute says an element is
/// nil: that it holds no content, text or child element.
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// The namespace prefixes in scope at an element, as its own and its
/// ancestors' `@xmlns:` keys in one input declare them, nearest first.
#[derive(Clone, Default)]
struct Prefixes(Option<Rc<Declaration>>);

/// A namespace prefix an element declares, inside the scope `outer`. Each element
/// has a scope of its own, so they share the one they are in: a copy each would take
/// time and memory in the product of the declarations and the elements.
struct Declaration {
    prefix: String,
    is_xsi: bool,
    outer: Prefixes,
}

impl Prefixes {
    /// These, with what `element` declares itself.
    fn within(&self, element: &Node<XmlLeaf>) -> Prefixes {
        let mut prefixes = self.clone();
        for (key, value) in element.as_map().into_iter().flatten() {
            if let (Some(prefix), Node::Leaf(XmlLeaf(uri))) = (key.strip_prefix("@xmlns:"), value) {
                prefixes = Prefixes(Some(Rc::new(Declaration {
                    prefix: prefix.to_owned(),
                    is_xsi: uri == XSI,
                    outer: prefixes,
                })));
            }
        }
        prefixes
    }

    /// Whether the innermost declaration of `prefix` binds it to [`XSI`].
    fn binds_xsi(&self, prefix: &str) -> bool {
        let mut scope = self;
        while let Some(declaration) = &scope.0 {
            if declaration.prefix == prefix {
                return declaration.is_xsi;
            }
            scope = &declaration.outer;
        }
        false
    }

    /// Whether `key` is `xsi:nil` under some prefix these bind to [`XSI`].
    fn binds_nil(&self, key: &str) -> bool {
        key.strip_prefix(ATTRIBUTE_PREFIX)
            .and_then(|name| name.split_once(':'))
            .is_some_and(|(prefix, local)| local == "nil" && self.binds_xsi(prefix))
    }

    /// `element`'s `xsi:nil` attribute, by whatever prefix these bind to
    /// [`XSI`]: its key, and whether it says the element is nil (`true` or
    /// `1`, around whitespace).
    fn nil<'n>(&self, element: &'n Node<XmlLeaf>) -> Option<(&'n str, &'n Node<XmlLeaf>, bool)> {
        let Node::Map(map) = element else {
            return None;
        };
        map.iter().find_map(|(key, value)| {
            let (prefix, local) = key.strip_prefix(ATTRIBUTE_PREFIX)?.split_once(':')?;
            (local == "nil" && self.binds_xsi(prefix)).then(|| {
                let nil = matches!(value, Node::Leaf(XmlLeaf(text))
                    if matches!(text.trim_matches(is_xml_space), "true" | "1"));
                (key.as_str(), value, nil)
            })
        })
    }
}

/// Whether `element` holds content: text, or a child element. An element
/// written empty holds none.
fn has_content(element: &Node<XmlLeaf>) -> bool {
    match element {
        Node::Leaf(XmlLeaf(text)) => !text.is_empty(),
        Node::Map(map) => map.iter().any(|(key, value)| {
            if key == TEXT_KEY {
                matches!(value, Node::Leaf(XmlLeaf(text)) if !text.is_empty())
            } else {
                is_child(key, value)
            }
        }),
        Node::Array(_) => false,
    }
}

/// Whether `element` holds a child element.
fn has_children(element: &Node<XmlLeaf>) -> bool {
    matches!(element, Node::Map(map) if map.iter().any(|(key, value)| is_child(key, value)))
}

/// Refuses an element of `document` (DESIRED), at any depth and in any list,
/// that is `xsi:nil` and holds content of its own, which a nil element cannot.
/// `path` names it, an element of a list by its position.
fn refuse_nil_beside_content(
    document: &Node<XmlLeaf>,
    scope: &Prefixes,
    path: &mut DiagnosticPath,
) -> Result<(), Error> {
    let Node::Map(map) = document else {
        return Ok(());
    };
    for (name, value) in map.iter().filter(|(name, _)| !is_value_key(name)) {
        let elements = match value {
            Node::Array(elements) => elements
                .iter()
                .enumerate()
                .map(|(i, e)| (Some(i), e))
                .collect(),
            element => vec![(None, element)],
        };
        path.push(Step::Key(name.clone()));
        for (index, element) in elements {
            if let Some(index) = index {
                path.push(Step::Index(index));
            }
            let scope = scope.within(element);
            if scope.nil(element).is_some_and(|(_, _, nil)| nil) && has_content(element) {
                return Err(Error::XmlNilBesideContent { path: path.clone() });
            }
            refuse_nil_beside_content(element, &scope, path)?;
            if index.is_some() {
                path.pop();
            }
        }
        path.pop();
    }
    Ok(())
}

/// Whether `value` is a list the merge left empty. XML has no way to write one:
/// it is no element at all.
fn is_empty_list(value: &Node<XmlLeaf>) -> bool {
    matches!(value, Node::Array(elements) if elements.is_empty())
}

/// Whether `key` holds one or more child elements.
fn is_child(key: &str, value: &Node<XmlLeaf>) -> bool {
    !is_value_key(key) && !is_empty_list(value)
}

/// `node` with the shapes [`Xml::unify`] and the merge can give it undone: a
/// one-element list is its element, an empty list is gone, a map holding only
/// text, or nothing, is that text, and whitespace beside child elements is gone.
/// Two documents that write the same XML are equal in this form.
pub(super) fn canonical(node: &Node<XmlLeaf>) -> Node<XmlLeaf> {
    match node {
        Node::Array(elements) if elements.len() == 1 => canonical(&elements[0]),
        Node::Array(elements) => Node::Array(elements.iter().map(canonical).collect()),
        Node::Map(map) => {
            let has_children = map.iter().any(|(key, value)| is_child(key, value));
            let kept: IndexMap<String, Node<XmlLeaf>> = map
                .iter()
                .filter(|(_, value)| !is_empty_list(value))
                .filter(|(key, value)| {
                    !(has_children && *key == TEXT_KEY && is_layout(Some(value)))
                })
                .map(|(key, value)| (key.clone(), canonical(value)))
                .collect();
            match kept.get(TEXT_KEY) {
                _ if kept.is_empty() => Node::Leaf(XmlLeaf(String::new())),
                Some(text) if kept.len() == 1 => text.clone(),
                _ => Node::Map(kept),
            }
        }
        Node::Leaf(leaf) => Node::Leaf(leaf.clone()),
    }
}

/// How a document writes what config-graft adds to it.
pub(super) struct Style {
    /// What one level of nesting adds to a line's indentation.
    pub(super) unit: String,
    pub(super) newline: &'static str,
    pub(super) empty: Empty,
    /// The quote a new attribute's value takes.
    pub(super) quote: char,
}

/// How an element with no content is written.
#[derive(Clone, Copy)]
pub(super) enum Empty {
    /// `<a/>`
    Slash,
    /// `<a />`
    SpaceSlash,
    /// `<a></a>`
    Pair,
}

/// What a first apply writes: two spaces a level, line feeds, `<a/>` and
/// double quotes.
impl Default for Style {
    fn default() -> Style {
        Style {
            unit: "  ".to_owned(),
            newline: "\n",
            empty: Empty::Slash,
            quote: '"',
        }
    }
}

impl Style {
    /// What closes the empty element `name` after its attributes.
    pub(super) fn empty_tail(&self, name: &str) -> String {
        match self.empty {
            Empty::Slash => "/>".to_owned(),
            Empty::SpaceSlash => " />".to_owned(),
            Empty::Pair => format!("></{name}>"),
        }
    }
}

/// One element of a result taken apart, as a start tag and content hold it.
pub(super) struct Parts<'r> {
    pub(super) attributes: Vec<(&'r str, &'r str)>,
    pub(super) text: &'r str,
    /// Child elements by name, in the result's order, an empty list left out.
    pub(super) children: Vec<(&'r str, Vec<&'r Node<XmlLeaf>>)>,
}

impl<'r> Parts<'r> {
    /// `node`, the element at `path`, taken apart, or why it has no XML form.
    pub(super) fn of(node: &'r Node<XmlLeaf>, path: &DiagnosticPath) -> Result<Parts<'r>, Refusal> {
        let refuse = |why, key: Option<&str>| {
            let mut path = path.clone();
            if let Some(key) = key {
                path.push(Step::Key(key.to_owned()));
            }
            Refusal::because(why).at(path)
        };
        let mut parts = Parts {
            attributes: Vec::new(),
            text: "",
            children: Vec::new(),
        };
        let map = match node {
            Node::Leaf(XmlLeaf(text)) => {
                parts.text = text;
                return Ok(parts);
            }
            Node::Array(_) => {
                return Err(refuse(
                    "a list directly inside a list has no XML form",
                    None,
                ));
            }
            Node::Map(map) => map,
        };
        for (key, value) in map {
            if let Some(attribute) = key.strip_prefix(ATTRIBUTE_PREFIX) {
                let Node::Leaf(XmlLeaf(value)) = value else {
                    return Err(refuse("an attribute holds a list or an element", Some(key)));
                };
                parts.attributes.push((attribute, value));
            } else if key == TEXT_KEY {
                let Node::Leaf(XmlLeaf(text)) = value else {
                    return Err(refuse(
                        "an element's text holds a list or an element",
                        Some(key),
                    ));
                };
                parts.text = text;
            } else if is_child(key, value) {
                let elements = match value {
                    Node::Array(elements) => elements.iter().collect(),
                    element => vec![element],
                };
                parts.children.push((key, elements));
            }
        }
        if !parts.children.is_empty() && !parts.text.chars().all(is_xml_space) {
            return Err(refuse(
                "the element would hold text beside child elements (mixed content)",
                None,
            ));
        }
        Ok(parts)
    }

    pub(super) fn has_content(&self) -> bool {
        !self.children.is_empty() || !self.text.is_empty()
    }
}

/// Writes `node` as the element `name`, or as one element per item of a list,
/// each line opening with `indent` and a child a level deeper, as `style` says.
pub(super) fn write_element(
    out: &mut String,
    name: &str,
    node: &Node<XmlLeaf>,
    indent: &str,
    style: &Style,
    path: &mut DiagnosticPath,
) -> Result<(), Refusal> {
    let elements: Vec<&Node<XmlLeaf>> = match node {
        Node::Array(elements) => elements.iter().collect(),
        element => vec![element],
    };
    write_elements(out, name, &elements, indent, style, path)
}

/// Writes each of `elements` as the element `name`, as [`write_element`] does.
fn write_elements(
    out: &mut String,
    name: &str,
    elements: &[&Node<XmlLeaf>],
    indent: &str,
    style: &Style,
    path: &mut DiagnosticPath,
) -> Result<(), Refusal> {
    path.push(Step::Key(name.to_owned()));
    for element in elements {
        let parts = Parts::of(element, path)?;
        out.push_str(indent);
        out.push('<');
        out.push_str(name);
        for (attribute, value) in &parts.attributes {
            out.push(' ');
            out.push_str(attribute);
            out.push('=');
            out.push(style.quote);
            escape_attribute(out, value, style.quote);
            out.push(style.quote);
        }
        if !parts.children.is_empty() {
            out.push('>');
            out.push_str(style.newline);
            let child_indent = format!("{indent}{}", style.unit);
            for (key, children) in &parts.children {
                write_elements(out, key, children, &child_indent, style, path)?;
            }
            out.push_str(indent);
            out.push_str("</");
            out.push_str(name);
            out.push('>');
        } else if parts.text.is_empty() {
            out.push_str(&style.empty_tail(name));
        } else {
            out.push('>');
            escape_text(out, parts.text);
            out.push_str("</");
            out.push_str(name);
            out.push('>');
        }
        out.push_str(style.newline);
    }
    path.pop();
    Ok(())
}

/// Element text, escaped so it reads back as `text`: a carriage return as a
/// reference, which XML's line-end normalization leaves alone.
pub(super) fn escape_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            c if needs_reference(c) => push_reference(out, c),
            c => out.push(c),
        }
    }
}

/// An attribute value inside `quote`, escaped so it reads back as `value`: a
/// tab, line feed or carriage return as a reference, which attribute-value
/// normalization leaves alone.
pub(super) fn escape_attribute(out: &mut String, value: &str, quote: char) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' if quote == '"' => out.push_str("&quot;"),
            '\'' if quote == '\'' => out.push_str("&apos;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c if needs_reference(c) => push_reference(out, c),
            c => out.push(c),
        }
    }
}

/// Whether `c` is written as a character reference wherever it appears: XML 1.1
/// forbids the C1 controls raw and reads U+0085 and U+2028 as line ends, and the
/// reference reads back as `c` under either version. A control character XML
/// 1.0 forbids (which only a 1.1 input can hold) can only be a reference, which
/// a 1.0 document refuses when the write is read back.
fn needs_reference(c: char) -> bool {
    matches!(
        c,
        '\u{1}'..='\u{8}'
            | '\u{b}'
            | '\u{c}'
            | '\u{e}'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{2028}'
    )
}

pub(super) fn push_reference(out: &mut String, c: char) {
    use std::fmt::Write as _;
    let _ = write!(out, "&#x{:X};", u32::from(c));
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::format::BYTE_ORDER_MARK;

    fn parse(text: &str) -> Node<XmlLeaf> {
        Xml::parse(text.as_bytes()).unwrap_or_else(|failure| panic!("{text}: {failure:?}"))
    }

    // A copy for each element would take the declarations times the elements.
    #[test]
    fn an_element_shares_the_declarations_it_is_under() {
        let outer = Prefixes::default().within(&map([("@xmlns:a", leaf(XSI))]));
        let declaration = |scope: &Prefixes| scope.0.clone().expect("a declaration in scope");
        let inside = outer.within(&map([("@b", leaf("1"))]));
        assert!(Rc::ptr_eq(&declaration(&inside), &declaration(&outer)));
        let rebound = outer.within(&map([("@xmlns:a", leaf("u"))]));
        assert!(Rc::ptr_eq(
            &declaration(&declaration(&rebound).outer),
            &declaration(&outer)
        ));
        assert!(outer.binds_xsi("a") && !rebound.binds_xsi("a"));
    }

    fn paths() -> InputPaths<'static> {
        InputPaths {
            target: Path::new("target.xml"),
            desired: Path::new("desired.xml"),
        }
    }

    fn refused(text: &str) -> ParseFailure {
        Xml::parse(text.as_bytes()).expect_err(text)
    }

    fn leaf(text: &str) -> Node<XmlLeaf> {
        Node::Leaf(XmlLeaf(text.to_owned()))
    }

    fn map<const N: usize>(entries: [(&str, Node<XmlLeaf>); N]) -> Node<XmlLeaf> {
        Node::Map(
            entries
                .map(|(k, v)| (k.to_owned(), v))
                .into_iter()
                .collect(),
        )
    }

    fn written(node: &Node<XmlLeaf>, current: &str) -> String {
        let target = Xml::parse(current.as_bytes()).unwrap();
        let pairing = Pairing::default();
        let bytes = Xml::serialize(node, &target, current.as_bytes(), &(), &pairing).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    fn child<'a>(node: &'a Node<XmlLeaf>, path: &[&str]) -> &'a Node<XmlLeaf> {
        path.iter()
            .fold(node, |node, key| &node.as_map().unwrap()[*key])
    }

    #[test]
    fn an_element_maps_to_attributes_text_and_children() {
        assert_eq!(
            parse(
                "<?xml version='1.0'?>\n<c v=\"1\" xmlns:p='urn:p'>\n  <a>x</a>\n  <b/>\n  \
                 <m unit=\"%\">1</m>\n  <a>y</a>\n  <p:q></p:q>\n</c>\n"
            ),
            map([(
                "c",
                map([
                    ("@v", leaf("1")),
                    ("@xmlns:p", leaf("urn:p")),
                    ("a", Node::Array(vec![leaf("x"), leaf("y")])),
                    ("b", leaf("")),
                    ("m", map([("@unit", leaf("%")), ("#text", leaf("1"))])),
                    ("p:q", leaf("")),
                ])
            )])
        );
    }

    #[test]
    fn a_doctype_is_read_as_one_normalized_value_beside_the_root() {
        let system = map([("!DOCTYPE", leaf("r SYSTEM \"a'b\"")), ("r", leaf(""))]);
        assert_eq!(parse("<!DOCTYPE r SYSTEM \"a'b\"><r/>"), system);
        assert_eq!(parse("<!DOCTYPE\n r  SYSTEM\t\"a'b\" ><r/>"), system);
        assert_eq!(
            parse("<!DOCTYPE r PUBLIC '-//X' 'q\"'\n><r/>"),
            map([
                ("!DOCTYPE", leaf("r PUBLIC \"-//X\" 'q\"'")),
                ("r", leaf(""))
            ])
        );
        assert_eq!(
            parse("<?xml version='1.1'?><!DOCTYPE\u{85}r\u{2028}SYSTEM 's'><r/>"),
            map([("!DOCTYPE", leaf("r SYSTEM \"s\"")), ("r", leaf(""))])
        );
        assert_eq!(
            parse("<!DOCTYPE r><r/>"),
            map([("!DOCTYPE", leaf("r")), ("r", leaf(""))])
        );
        // Line ends as each version reads them; a public identifier's whitespace
        // as XML matches it.
        let spaced = map([
            ("!DOCTYPE", leaf("r PUBLIC \"-//A B\" \"a\nb\"")),
            ("r", leaf("")),
        ]);
        assert_eq!(
            parse("<!DOCTYPE r PUBLIC ' -//A \r\n B\n' \"a\r\nb\"><r/>"),
            spaced
        );
        assert_eq!(
            parse("<?xml version='1.1'?><!DOCTYPE r PUBLIC '-//A\u{2028}B' 'a\u{85}b'><r/>"),
            spaced
        );
        assert_eq!(
            parse("<!DOCTYPE r SYSTEM 'a\u{85}b'><r/>"),
            map([("!DOCTYPE", leaf("r SYSTEM \"a\u{85}b\"")), ("r", leaf(""))])
        );
    }

    #[test]
    fn the_read_back_compares_the_doctype() {
        let result = map([("!DOCTYPE", leaf("r SYSTEM \"s\"")), ("r", leaf(""))]);
        assert!(Xml::reads_back("<!DOCTYPE r SYSTEM 's'><r/>", &result, Written::InPlace).is_ok());
        for text in ["<r/>", "<!DOCTYPE r SYSTEM 't'><r/>"] {
            let refusal = Xml::reads_back(text, &result, Written::InPlace).expect_err(text);
            assert!(
                format!("{refusal:?}").contains("!DOCTYPE"),
                "{text}: {refusal:?}"
            );
        }
    }

    #[test]
    fn text_is_read_as_xml_reads_it() {
        assert_eq!(
            parse("<r><t> a &amp; <![CDATA[<b>]]><!-- c -->d\r\ne </t></r>"),
            map([("r", map([("t", leaf(" a & <b>d\ne"))]))])
        );
        assert_eq!(parse("<r>  </r>"), map([("r", leaf("  "))]));
    }

    #[test]
    fn attribute_values_are_read_as_the_parser_reads_them() {
        let astral = char::from_u32(0x1F600).unwrap();
        let values = [
            "plain".to_owned(),
            "a\tb\nc\r\nd\re".to_owned(),
            "&lt;&gt;&amp;&apos;&quot;".to_owned(),
            "&#9;&#10;&#13;&#x20AC;&#65;".to_owned(),
            "  spaced  ".to_owned(),
            String::new(),
            format!("caf{} {astral}", char::from_u32(0xE9).unwrap()),
        ];
        for raw in values {
            let text = format!("<r a=\"{raw}\"/>");
            let document = roxmltree::Document::parse(&text).unwrap();
            let expected = document.root_element().attribute("a").unwrap();
            assert_eq!(
                attribute_value(&raw, Version::V1_0).as_deref(),
                Some(expected),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn an_empty_document_is_the_empty_mapping() {
        assert_eq!(parse(""), Node::empty_map());
        assert_eq!(parse(" \n\t"), Node::empty_map());
        assert_eq!(parse(BYTE_ORDER_MARK), Node::empty_map());
    }

    #[test]
    fn what_config_graft_does_not_read_is_refused() {
        let unsupported = |text: &str| match refused(text) {
            ParseFailure::Unsupported(what) => what,
            other => panic!("{text}: {other:?}"),
        };
        assert_eq!(
            unsupported("<r>a<b/></r>"),
            "text beside child elements (mixed content)"
        );
        assert_eq!(
            unsupported("<!DOCTYPE r [<!ENTITY e 'x'>]><r>&e;</r>"),
            "an internal DTD subset"
        );
        assert_eq!(
            unsupported("<!DOCTYPE r [ ]><r/>"),
            "an internal DTD subset"
        );
        assert_eq!(
            unsupported("<?xml version='1.0' encoding='ISO-8859-1'?><r/>"),
            "a document declared in an encoding other than UTF-8"
        );
        assert_eq!(unsupported("<plist version=\"1.0\"><dict/></plist>"), PLIST);
        assert_eq!(
            unsupported(
                "<!-- c --><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                 \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><dict/>"
            ),
            PLIST
        );
    }

    #[test]
    fn an_external_doctype_is_read_and_never_fetched() {
        let fontconfig = "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \
                          \"urn:fontconfig:fonts.dtd\">\n<fontconfig><dir>~/f</dir></fontconfig>";
        assert_eq!(
            parse(fontconfig),
            map([
                (
                    "!DOCTYPE",
                    leaf("fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\"")
                ),
                ("fontconfig", map([("dir", leaf("~/f"))]))
            ])
        );
        assert_eq!(
            parse("<!DOCTYPE r SYSTEM \"a[b\"><r/>"),
            map([("!DOCTYPE", leaf("r SYSTEM \"a[b\"")), ("r", leaf(""))])
        );
        assert!(matches!(
            refused("<!DOCTYPE r SYSTEM \"http://127.0.0.1:1/x.dtd\"><r>&e;</r>"),
            ParseFailure::Syntax(_)
        ));
    }

    #[test]
    fn utf8_in_any_case_and_xml_1_1_are_read() {
        for declaration in [
            "<?xml version='1.0' encoding='utf-8'?>",
            "<?xml version=\"1.0\" encoding = \"UTF-8\" ?>",
            "<?xml version=\"1.1\"?>",
        ] {
            assert_eq!(parse(&format!("{declaration}<r/>")), map([("r", leaf(""))]));
        }
    }

    #[test]
    fn nesting_is_capped_before_anything_recurses() {
        let nested = |depth: usize| format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth));
        assert!(Xml::parse(nested(MAX_ELEMENT_DEPTH).as_bytes()).is_ok());
        assert!(matches!(
            refused(&nested(MAX_ELEMENT_DEPTH + 1)),
            ParseFailure::TooDeep
        ));
        assert!(matches!(refused(&nested(200_000)), ParseFailure::TooDeep));
    }

    #[test]
    fn an_undeclared_namespace_prefix_is_refused_by_name() {
        assert!(matches!(
            refused("<r><c xsi:nil='true'/></r>"),
            ParseFailure::Unsupported("a namespace prefix the document does not declare")
        ));
    }

    #[test]
    fn a_character_reference_to_what_is_not_a_character_is_refused() {
        // The parser refuses them itself, where it would once have read U+FFFD.
        for (text, at) in [
            ("<r>&#xd802;&#xdc02;</r>", "line 1, column 4"),
            ("<r>\n  <k>&#55296;</k></r>", "line 2, column 6"),
            ("<r>&#x110000;</r>", "line 1, column 4"),
            ("<r k='a&#xdfff;'/>", "line 1, column 8"),
        ] {
            let ParseFailure::Syntax(detail) = refused(text) else {
                panic!("{text} was not refused as malformed");
            };
            assert_eq!(
                detail,
                format!("{at}: malformed entity reference"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_character_reference_is_read_only_where_it_is_one() {
        for text in [
            "<r><!-- &#xd800; --><k>&#x9;&#x10FFFF;&#xFFFD;</k></r>",
            "<r><![CDATA[&#xd800;]]></r>",
            "<r><?pi &#xd800;?></r>",
            "<r><!--&#--></r>",
            "<r><![CDATA[&#]]></r>",
            "<r><?pi &#?></r>",
        ] {
            assert!(Xml::parse(text.as_bytes()).is_ok(), "{text}");
        }
    }

    #[test]
    fn a_syntax_error_names_its_line_and_column() {
        let ParseFailure::Syntax(detail) = refused("<r>\n  <k></r>") else {
            panic!("expected a syntax failure");
        };
        assert_eq!(detail, "line 2, column 6: expected the closing tag of 'k'");
    }

    #[test]
    fn an_offset_inside_a_character_is_placed_at_that_character() {
        let ParseFailure::Syntax(detail) = syntax_at("<r>\u{85}x", Version::V1_1, 4, "m") else {
            panic!("expected a syntax failure");
        };
        assert_eq!(detail, "line 1, column 4: m");
    }

    #[test]
    fn an_xml_1_1_error_is_placed_by_1_1_line_ends() {
        let declared = "<?xml version='1.1'?>\n";
        for (body, at) in [
            ("<r>\u{85}\u{2028}  <k></r>", "line 4, column 6: "),
            ("<r>\u{85}x&#xD800;</r>", "line 3, column 2: "),
            ("<r>\u{2028}\u{86}</r>", "line 3, column 1: "),
            ("<r>\u{85}<?Xml x?></r>", "line 3, column 3: "),
            ("<r\u{85}a:b:c='1'/>", "line 3, column 1: "),
        ] {
            let ParseFailure::Syntax(detail) = refused(&format!("{declared}{body}")) else {
                panic!("expected a syntax failure: {body:?}");
            };
            assert!(detail.starts_with(at), "{body:?}: {detail}");
        }
    }

    fn unified(
        target: &str,
        desired: &str,
        base: Option<&str>,
        merge_keys: &[&str],
        lists: &[&str],
    ) -> [Node<XmlLeaf>; 3] {
        let specs: Vec<String> = merge_keys.iter().map(|s| (*s).to_owned()).collect();
        let lists: Vec<ManagedPath> = lists
            .iter()
            .map(|path| path.split('/').map(String::from).collect())
            .collect();
        let (mut target, mut desired) = (parse(target), parse(desired));
        let mut base = base.map(parse);
        Xml::unify(
            &MergeKeys::parse(&specs, "/").unwrap(),
            &lists,
            &paths(),
            &mut target,
            &mut desired,
            base.as_mut(),
        )
        .unwrap();
        [target, desired, base.unwrap_or_else(Node::empty_map)]
    }

    #[test]
    fn a_name_repeated_in_any_input_is_a_list_in_all_of_them() {
        let [target, desired, base] = unified(
            "<r><d id='1'/></r>",
            "<r><d id='2'/><d id='3'/></r>",
            Some("<r><d id='1'/></r>"),
            &[],
            &[],
        );
        let one = |id: &str| map([("@id", leaf(id))]);
        assert_eq!(
            target,
            map([("r", map([("d", Node::Array(vec![one("1")]))]))])
        );
        assert_eq!(
            desired,
            map([("r", map([("d", Node::Array(vec![one("2"), one("3")]))]))])
        );
        assert_eq!(
            base,
            map([("r", map([("d", Node::Array(vec![one("1")]))]))])
        );
    }

    #[test]
    fn a_list_inside_a_record_is_unified_across_records() {
        let [target, desired, _] = unified(
            "<r><f id='a'><d>1</d><d>2</d></f><f id='b'/></r>",
            "<r><f id='a'><d>3</d></f></r>",
            None,
            &[],
            &[],
        );
        let Node::Array(records) = child(&desired, &["r", "f"]) else {
            panic!("f is not a list: {desired:?}");
        };
        assert_eq!(child(&records[0], &["d"]), &Node::Array(vec![leaf("3")]));
        let Node::Array(records) = child(&target, &["r", "f"]) else {
            panic!("f is not a list: {target:?}");
        };
        assert_eq!(records[1], map([("@id", leaf("b"))]));
    }

    #[test]
    fn a_merge_key_or_a_list_flag_makes_a_single_element_a_list() {
        let as_list = |merge_keys: &[&str], lists: &[&str]| {
            let [target, desired, _] = unified(
                "<s><servers><server><id>a</id></server></servers></s>",
                "<s><servers><server><id>b</id></server></servers></s>",
                None,
                merge_keys,
                lists,
            );
            [target, desired].map(|document| {
                matches!(
                    child(&document, &["s", "servers", "server"]),
                    Node::Array(_)
                )
            })
        };
        assert_eq!(as_list(&[], &[]), [false, false]);
        assert_eq!(as_list(&["s/servers/server=id"], &[]), [true, true]);
        assert_eq!(as_list(&["id"], &[]), [true, true]);
        assert_eq!(as_list(&["name"], &[]), [false, false]);
        assert_eq!(as_list(&[], &["s/servers/server"]), [true, true]);
        assert_eq!(as_list(&[], &["servers/server"]), [false, false]);
    }

    #[test]
    fn a_scope_inside_a_list_anchors_at_its_records() {
        let [target, _, _] = unified(
            "<r><f id='a'><d id='1'/></f><f id='b'><d id='1'/></f></r>",
            "<r/>",
            None,
            &["d=@id"],
            &[],
        );
        let Node::Array(records) = child(&target, &["r", "f"]) else {
            panic!("f is not a list");
        };
        for record in records {
            assert!(matches!(child(record, &["d"]), Node::Array(_)));
        }
    }

    #[test]
    fn text_is_lifted_where_another_input_has_attributes() {
        let [target, desired, _] = unified(
            "<o><m unit='%'>1</m><e/></o>",
            "<o><m>2</m><e><x/></e></o>",
            None,
            &[],
            &[],
        );
        assert_eq!(
            target,
            map([(
                "o",
                map([
                    ("m", map([("@unit", leaf("%")), ("#text", leaf("1"))])),
                    ("e", map([])),
                ])
            )])
        );
        assert_eq!(
            desired,
            map([(
                "o",
                map([
                    ("m", map([("#text", leaf("2"))])),
                    ("e", map([("x", leaf(""))])),
                ])
            )])
        );
    }

    #[test]
    fn different_root_elements_are_refused() {
        let error = Xml::unify(
            &MergeKeys::default(),
            &Vec::new(),
            &paths(),
            &mut parse("<a/>"),
            &mut parse("<b/>"),
            None,
        )
        .err()
        .expect("different roots are refused");
        assert!(matches!(error, Error::XmlRootMismatch { .. }), "{error}");
        assert!(Xml::unify(
            &MergeKeys::default(),
            &Vec::new(),
            &paths(),
            &mut parse("<a/>"),
            &mut parse(""),
            Some(&mut parse("<b/>")),
        )
        .is_ok());
    }

    #[test]
    fn a_first_apply_writes_a_declaration_and_two_space_indents() {
        let node = parse("<r a='1 &amp; &quot;2&quot;'><k>x &lt; y</k><e/><l>1</l><l>2</l></r>");
        assert_eq!(
            written(&node, ""),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<r a=\"1 &amp; &quot;2&quot;\">\n  \
             <k>x &lt; y</k>\n  <e/>\n  <l>1</l>\n  <l>2</l>\n</r>\n"
        );
    }

    #[test]
    fn a_write_keeps_the_prolog_and_byte_order_mark() {
        let current =
            format!("{BYTE_ORDER_MARK}<!-- app --><!DOCTYPE r SYSTEM \"r.dtd\">\n<r><old/></r>");
        assert_eq!(
            written(&parse("<!DOCTYPE r SYSTEM 'r.dtd'><r><new/></r>"), &current),
            format!("{BYTE_ORDER_MARK}<!-- app --><!DOCTYPE r SYSTEM \"r.dtd\">\n<r><new/></r>")
        );
        assert_eq!(written(&parse("<r/>"), "<r/>"), "<r/>");
    }

    #[test]
    fn values_that_normalization_would_change_round_trip() {
        let node = map([(
            "r",
            map([
                ("@a", leaf("tab\tline\ncr\r end")),
                ("#text", leaf("cr\r and ]]> end")),
            ]),
        )]);
        let text = written(&node, "");
        assert_eq!(canonical(&parse(&text)), canonical(&node), "{text}");
    }

    #[test]
    fn a_result_with_no_root_keeps_targets_root_emptied() {
        assert_eq!(
            written(
                &Node::empty_map(),
                "<?xml version=\"1.0\"?>\n<cfg><a>1</a></cfg>\n"
            ),
            "<?xml version=\"1.0\"?>\n<cfg/>\n"
        );
        assert_eq!(written(&Node::empty_map(), ""), "");
    }

    #[test]
    fn a_result_xml_cannot_hold_is_refused() {
        let (target, pairing) = (Node::empty_map(), Pairing::default());
        let refusal = |node: &Node<XmlLeaf>| match Xml::serialize(node, &target, b"", &(), &pairing)
            .unwrap_err()
        {
            Error::UnsafeEdit { refusal, .. } => refusal.why,
            other => panic!("{other}"),
        };
        assert_eq!(
            refusal(&map([("r", map([("#text", leaf("t")), ("c", leaf(""))]))])),
            "the element would hold text beside child elements (mixed content)"
        );
        assert_eq!(
            refusal(&map([("a", leaf("")), ("b", leaf(""))])),
            "the result has more than one root element"
        );
        assert_eq!(
            refusal(&map([("r", map([("@a", map([]))]))])),
            "an attribute holds a list or an element"
        );
        assert_eq!(
            refusal(&map([(
                "r",
                map([("l", Node::Array(vec![Node::Array(vec![])]))])
            )])),
            "a list directly inside a list has no XML form"
        );
    }

    #[test]
    fn a_scope_counts_from_the_nearest_list_above_it() {
        let lists_at = |merge_keys: &[&str]| {
            let [target, _, _] = unified(
                "<r><f id='a'><g k='1'><d id='1'/></g></f></r>",
                "<r/>",
                None,
                merge_keys,
                &[],
            );
            let f = child(&target, &["r", "f"]);
            let g = match f {
                Node::Array(records) => child(&records[0], &["g"]),
                record => child(record, &["g"]),
            };
            let d = match g {
                Node::Array(records) => child(&records[0], &["d"]),
                record => child(record, &["d"]),
            };
            [f, g, d].map(|node| matches!(node, Node::Array(_)))
        };
        assert_eq!(lists_at(&["r/f=@id", "g=@k", "d=@id"]), [true, true, true]);
        assert_eq!(lists_at(&["r/f=@id", "g/d=@id"]), [true, false, true]);
        assert_eq!(
            lists_at(&["r/f=@id", "g=@k", "g/d=@id"]),
            [true, true, false]
        );
        assert_eq!(lists_at(&["r/f=@id", "r/f/g=@k"]), [true, false, false]);
        assert_eq!(lists_at(&["r/f/g=@k"]), [false, true, false]);
        assert_eq!(lists_at(&["f=@id"]), [false, false, false]);
    }

    #[test]
    fn a_list_path_runs_from_the_root_through_a_list() {
        let [target, _, _] = unified(
            "<r><f id='a'><d/></f><f id='b'/></r>",
            "<r/>",
            None,
            &[],
            &["r/f/d"],
        );
        let Node::Array(records) = child(&target, &["r", "f"]) else {
            panic!("f is not a list");
        };
        assert_eq!(child(&records[0], &["d"]), &Node::Array(vec![leaf("")]));
    }

    #[test]
    fn a_list_path_that_names_no_element_is_reported() {
        let unused = |lists: &[&str]| {
            let lists: Vec<ManagedPath> = lists
                .iter()
                .map(|path| path.split('/').map(String::from).collect())
                .collect();
            let Ok(warnings) = Xml::unify(
                &MergeKeys::default(),
                &lists,
                &paths(),
                &mut parse("<r><a><b/></a></r>"),
                &mut parse("<r/>"),
                None,
            ) else {
                panic!("same root elements are unified");
            };
            warnings
                .into_iter()
                .map(|warning| match warning.kind {
                    WarningKind::UnusedList { path, .. } => path,
                    _ => panic!("not an unused --list warning"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(unused(&["r/a", "r/a/b"]), Vec::<String>::new());
        assert_eq!(
            unused(&["a", "r", "r/b", "r/a/c"]),
            ["a", "r", "r/b", "r/a/c"]
        );
    }

    #[test]
    fn whitespace_across_lines_beside_another_inputs_children_is_layout() {
        let [target, desired, base] = unified(
            "<r><p><x/></p><m a='1'><y/></m></r>",
            "<r><p>\n  </p><m a='1'>\n</m></r>",
            Some("<r><p>\r\n</p></r>"),
            &[],
            &[],
        );
        assert_eq!(child(&desired, &["r", "p"]), &map([]));
        assert_eq!(child(&desired, &["r", "m"]), &map([("@a", leaf("1"))]));
        assert_eq!(child(&base, &["r", "p"]), &map([]));
        assert_eq!(child(&target, &["r", "p"]), &map([("x", leaf(""))]));
        let [_, desired, _] = unified("<r><p><x/></p></r>", "<r><p> x </p></r>", None, &[], &[]);
        assert_eq!(child(&desired, &["r", "p"]), &map([("#text", leaf(" x "))]));
        let [_, desired, _] = unified(
            "<r><m><y/></m><n a='2'/></r>",
            "<r><m a='1'> x </m><n a='1'> </n></r>",
            None,
            &[],
            &[],
        );
        assert_eq!(
            child(&desired, &["r", "m"]),
            &map([("@a", leaf("1")), ("#text", leaf(" x "))])
        );
        assert_eq!(
            child(&desired, &["r", "n"]),
            &map([("@a", leaf("1")), ("#text", leaf(" "))])
        );
    }

    #[test]
    fn targets_element_without_a_list_desired_and_base_hold_holds_an_empty_one() {
        let held_by = |desired: &str, base: &str| {
            let [target, _, _] = unified("<r><p><k>x</k></p></r>", desired, Some(base), &[], &[]);
            child(&target, &["r", "p"]).clone()
        };
        let both = "<r><p><c>1</c><c>2</c></p></r>";
        assert_eq!(
            held_by(both, both),
            map([("k", leaf("x")), ("c", Node::Array(vec![]))])
        );
        let [target, _, _] = unified(
            "<r><f n='1'><c>1</c><c>2</c></f><f n='2'/></r>",
            "<r><f n='1'><c>1</c><c>2</c></f><f n='2'/></r>",
            Some("<r><f n='1'><c>1</c><c>2</c></f></r>"),
            &[],
            &[],
        );
        let Node::Array(records) = child(&target, &["r", "f"]) else {
            panic!("f is not a list");
        };
        assert_eq!(records[1], map([("@n", leaf("2"))]));
        assert_eq!(held_by("<r><p/></r>", both), map([("k", leaf("x"))]));
        assert_eq!(held_by(both, "<r><p/></r>"), map([("k", leaf("x"))]));
        let [_, desired, base] = unified(
            "<r><p><k>x</k></p></r>",
            "<r><p><k>y</k></p></r>",
            Some(both),
            &[],
            &[],
        );
        assert!(!child(&desired, &["r", "p"])
            .as_map()
            .unwrap()
            .contains_key("c"));
        assert_eq!(
            child(&base, &["r", "p"]).as_map().unwrap()["c"],
            Node::Array(vec![leaf("1"), leaf("2")])
        );
    }

    #[test]
    fn whitespace_is_read_alike_in_every_input() {
        let records = "<r><i n='a'><s> </s></i><i n='b'><s><x/></s></i><p>\n</p></r>";
        let [target, desired, base] =
            unified(records, records, Some("<r><p><z/></p></r>"), &[], &[]);
        for document in [&target, &desired] {
            let Node::Array(items) = child(document, &["r", "i"]) else {
                panic!("i is not a list");
            };
            assert_eq!(child(&items[0], &["s"]), &map([("#text", leaf(" "))]));
            assert_eq!(child(document, &["r", "p"]), &map([]));
        }
        assert_eq!(target, desired);
        assert_eq!(child(&base, &["r", "p"]), &map([("z", leaf(""))]));
    }

    #[test]
    fn canonical_undoes_only_what_xml_cannot_tell_apart() {
        let pairs = [
            (Node::Array(vec![leaf("x")]), leaf("x")),
            (map([]), leaf("")),
            (map([("#text", leaf("x"))]), leaf("x")),
            (
                map([("#text", leaf("\n  ")), ("c", leaf(""))]),
                map([("c", leaf(""))]),
            ),
            (map([("c", Node::Array(vec![]))]), leaf("")),
            (
                map([("@a", leaf("1")), ("c", Node::Array(vec![]))]),
                map([("@a", leaf("1"))]),
            ),
        ];
        for (shaped, plain) in pairs {
            assert_eq!(canonical(&shaped), canonical(&plain), "{shaped:?}");
        }
        let distinct = [
            (Node::Array(vec![leaf("x"), leaf("x")]), leaf("x")),
            (map([("#text", leaf("x")), ("@a", leaf("1"))]), leaf("x")),
            (map([("#text", leaf(" "))]), leaf("")),
            (
                map([("#text", leaf(" y ")), ("c", leaf(""))]),
                map([("c", leaf(""))]),
            ),
            (map([("@a", leaf(""))]), leaf("")),
        ];
        for (left, right) in distinct {
            assert_ne!(canonical(&left), canonical(&right), "{left:?}");
        }
    }

    #[test]
    fn a_write_holding_one_element_lists_and_lifted_text_is_accepted() {
        let node = map([(
            "r",
            map([
                ("l", Node::Array(vec![map([("#text", leaf("1"))])])),
                ("e", map([])),
                ("p", map([("#text", leaf("\n")), ("c", leaf(""))])),
            ]),
        )]);
        assert_eq!(
            written(&node, ""),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<r>\n  <l>1</l>\n  <e/>\n  <p>\n    \
             <c/>\n  </p>\n</r>\n"
        );
    }

    #[test]
    fn characters_xml_1_1_reads_differently_are_written_as_references() {
        let text = format!(
            "a{}b{}c{}d",
            char::from_u32(0x85).unwrap(),
            char::from_u32(0x2028).unwrap(),
            char::from_u32(0x7f).unwrap()
        );
        let node = map([("r", map([("@a", leaf(&text)), ("#text", leaf(&text))]))]);
        let out = written(&node, "<?xml version=\"1.1\"?><r/>");
        assert_eq!(
            out,
            "<?xml version=\"1.1\"?><r a=\"a&#x85;b&#x2028;c&#x7F;d\">a&#x85;b&#x2028;c&#x7F;d</r>"
        );
    }

    #[test]
    fn text_is_read_as_the_parser_reads_it() {
        let contents = [
            "plain",
            "a&amp;b&lt;c&gt;d&apos;e&quot;f",
            "&#9;&#10;&#13;&#x20AC;&#65;",
            "x<![CDATA[<y>&amp;]]>z",
            "<![CDATA[one\r\ntwo\rthree]]>",
            "l1\r\nl2\rl3\n\r\nl4",
            "a<!-- c -->b<?pi x?>c",
            "a\r<!--c-->\nb",
            "<![CDATA[a\r]]>\nb",
            "  spaced  \t",
            "",
        ];
        for content in contents {
            let text = format!("<r>{content}</r>");
            let expected: String = roxmltree::Document::parse(&text)
                .unwrap()
                .root_element()
                .children()
                .filter(roxmltree::Node::is_text)
                .filter_map(|child| child.text())
                .collect();
            assert_eq!(parse(&text), map([("r", leaf(&expected))]), "{content:?}");
        }
    }

    #[test]
    fn whitespace_laying_out_a_comment_at_the_edge_of_text_is_no_part_of_it() {
        for (content, text) in [
            // As pkgs.formats.xml writes `#comment` beside `#text`, the end
            // tag indented on the text's line.
            ("\n  <!--c-->\nt  ", "t"),
            ("\n  <!--c-->\nt", "t"),
            ("\n  <!--c-->\n  <?pi x?>\n  t\n", "t"),
            ("t\n<!--c-->\n", "t"),
            ("\n  <!--a-->\n  t\n  <!--b-->\n", "t"),
            ("\r\n  <!--c-->\r\nt", "t"),
            ("\n  <!--c-->\n", ""),
            ("<!--c-->", ""),
            // Between two runs of text, whitespace is the text's own.
            ("\nline1\n<!--note-->\nline2\n", "\nline1\n\nline2"),
            // After the text's last character, whitespace is layout on one
            // line too; before its first, only when it spans lines.
            ("<!--c--> t", " t"),
            ("t <!--c-->", "t"),
            ("<!--c-->t \t", "t"),
            ("t <!--c--> ", "t"),
            (" <!--c--> ", "  "),
            // A reference is text, not layout.
            ("<!--c-->&#10;t", "\nt"),
            ("<!--c-->t&#32;", "t "),
            ("\n<!--c--><![CDATA[ t]]>", " t"),
            // With no comment, nothing changes.
            ("\nt\n", "\nt\n"),
            ("t  ", "t  "),
            ("\n", "\n"),
            // Leading whitespace goes only on the side a comment stands on.
            ("\n  t<!--c-->", "\n  t"),
            ("t\n<!--c-->", "t"),
            ("<!--c--> \nttttt", "ttttt"),
            ("a\nb<!--c--> ", "a\nb"),
        ] {
            assert_eq!(
                parse(&format!("<r>{content}</r>")),
                map([("r", leaf(text))]),
                "{content:?}"
            );
        }
        assert_eq!(
            parse("<r a='1'>\n  <!--c-->\nt</r>"),
            map([("r", map([("@a", leaf("1")), ("#text", leaf("t"))]))])
        );
        assert_eq!(
            parse("<?xml version='1.1'?><r>\u{85}  <!--c-->\u{2028}t</r>"),
            map([("r", leaf("t"))])
        );
        assert_eq!(
            parse("<?xml version='1.1'?><r> <!--c--> </r>"),
            map([("r", leaf("  "))])
        );
    }

    #[test]
    fn xml_1_1_line_ends_and_control_references_are_read_as_it_reads_them() {
        let text = "<?xml version=\"1.1\"?>\n<r\u{85}a=\"x&#x1;y\u{85}z\r\u{85}w\">\
                    p\u{85}q\r\u{85}s\u{2028}t&#x1F;<![CDATA[u\u{85}v]]></r>";
        assert_eq!(
            parse(text),
            map([(
                "r",
                map([
                    ("@a", leaf("x\u{1}y z w")),
                    ("#text", leaf("p\nq\ns\nt\u{1f}u\nv")),
                ])
            )])
        );
        // In XML 1.0 both are characters like any other, and a reference to a
        // control character is not a character at all.
        assert_eq!(
            parse("<r>p\u{85}q\u{2028}</r>"),
            map([("r", leaf("p\u{85}q\u{2028}"))])
        );
        assert!(matches!(refused("<r>&#x1;</r>"), ParseFailure::Syntax(_)));
        // Only a reference to such a control character is given to the parser
        // as a tab, so other namespace names stay apart, and two that differ
        // only in which control character they name are one to it.
        let names = |a: &str, b: &str| {
            format!("<?xml version='1.1'?><r xmlns:a='u{a}' xmlns:b='u{b}' a:x='1' b:x='2'/>")
        };
        assert!(matches!(parse(&names("&#65;", "&#66;")), Node::Map(_)));
        assert!(matches!(
            refused(&names("&#1;", "&#2;")),
            ParseFailure::Syntax(_)
        ));
        // A NEL is whitespace wherever 1.1 reads markup, the prolog included.
        assert_eq!(
            parse(
                "<?xml version='1.1'?>\u{85}<!DOCTYPE\u{85}r\u{85}PUBLIC\u{85}'-//A\u{85}B'\u{85}'r.dtd'>\
                 <r><?pi\u{85}x?></r>"
            ),
            map([
                ("!DOCTYPE", leaf("r PUBLIC \"-//A B\" \"r.dtd\"")),
                ("r", leaf(""))
            ])
        );
        assert!(matches!(
            refused("<!DOCTYPE r PUBLIC '-//A\u{85}B' 'r.dtd'><r/>"),
            ParseFailure::Syntax(_)
        ));
    }

    #[test]
    fn a_character_reference_is_read_only_as_xml_writes_one() {
        for text in [
            "<r>&#+65;</r>",
            "<r a='&#+65;'/>",
            "<r>&#x+41;</r>",
            "<?xml version='1.1'?><r>&#+1;</r>",
            "<?xml version='1.1'?><r a='&#x+1;'/>",
        ] {
            assert!(matches!(refused(text), ParseFailure::Syntax(_)), "{text}");
        }
        assert_eq!(
            parse("<?xml version='1.1'?><r>&#0001;&#x01;&#65;</r>"),
            map([("r", leaf("\u{1}\u{1}A"))])
        );
        assert_eq!(character_reference("65;"), Some((65, 3)));
        assert_eq!(character_reference("x41;rest"), Some((65, 4)));
        for after_hash in ["+65;", "x;", ";", "65", "x4g;", "99999999999;"] {
            assert_eq!(character_reference(after_hash), None, "{after_hash}");
        }
    }

    #[test]
    fn what_xml_1_1_restricts_to_references_is_refused_written_as_itself() {
        let ParseFailure::Syntax(detail) = refused("<?xml version='1.1'?>\n<r>a\u{80}</r>") else {
            panic!("a raw C1 control was read");
        };
        assert_eq!(
            detail,
            "line 2, column 5: U+0080 may appear in XML 1.1 only as a character reference"
        );
        for (text, column) in [
            ("<?xml version='1.1'\u{85}?><r/>", 20),
            ("<?xml version='1.1' \u{2028}?><r/>", 21),
        ] {
            let ParseFailure::Syntax(detail) = refused(text) else {
                panic!("a line end in the declaration was read");
            };
            assert_eq!(
                detail,
                format!("line 1, column {column}: the XML declaration cannot hold a NEL or U+2028")
            );
        }
        assert!(matches!(
            refused("<?xml version='1.1'?><r>&#0;</r>"),
            ParseFailure::Syntax(_)
        ));
    }

    #[test]
    fn a_control_character_is_written_as_a_reference_only_xml_1_1_reads() {
        let node = map([("r", leaf("a\u{1}b"))]);
        assert_eq!(
            written(&node, "<?xml version=\"1.1\"?><r/>"),
            "<?xml version=\"1.1\"?><r>a&#x1;b</r>"
        );
        // A first apply writes XML 1.1, the only XML that can hold it.
        assert_eq!(
            Xml::write_canonical(&node).unwrap(),
            "<?xml version=\"1.1\" encoding=\"UTF-8\"?>\n<r>a&#x1;b</r>\n"
        );
        let target = Xml::parse(b"<r/>").unwrap();
        let error = Xml::serialize(&node, &target, b"<r/>", &(), &Pairing::default()).unwrap_err();
        let Error::UnsafeEdit { refusal, .. } = error else {
            panic!("{error}");
        };
        assert!(refusal.why.contains("XML 1.0 cannot"), "{}", refusal.why);
    }

    #[test]
    fn an_element_with_more_attributes_than_the_cap_is_refused_before_parsing() {
        let tag = |count: usize| {
            let attributes: String = (0..count).map(|i| format!(" a{i}='>{i}'")).collect();
            format!("<!-- <a x=1> --><?pi y=2?><r{attributes}><![CDATA[ z=3 ]]></r>")
        };
        let Node::Map(document) = parse(&tag(MAX_ATTRIBUTES)) else {
            panic!("not a document");
        };
        assert_eq!(document["r"].as_map().unwrap().len(), MAX_ATTRIBUTES + 1);
        assert!(matches!(
            refused(&tag(MAX_ATTRIBUTES + 1)),
            ParseFailure::Unsupported("an element with more than 1024 attributes")
        ));
        // Quick however many there are, so a run never waits on the parser.
        let started = std::time::Instant::now();
        refused(&tag(100_000));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        // A quoted literal in a declaration holds no tag.
        let attributes: String = (0..=MAX_ATTRIBUTES).map(|i| format!(" a{i}=1")).collect();
        let document = parse(&format!("<!DOCTYPE r SYSTEM \"a>b<r{attributes}>\"><r/>"));
        assert_eq!(child(&document, &["r"]), &leaf(""));
        assert!(matches!(refused("<!--><r/>"), ParseFailure::Syntax(_)));
    }

    #[test]
    fn more_namespace_declarations_in_scope_than_the_cap_are_refused_before_parsing() {
        // `levels` nested elements, each declaring `each` prefixes of its own.
        let nested = |levels: usize, each: usize| {
            let opened: String = (0..levels)
                .map(|level| {
                    let declared: String = (0..each)
                        .map(|i| format!(" xmlns:p{level}x{i}  = 'u{i}'"))
                        .collect();
                    format!("<e{declared}>")
                })
                .collect();
            format!("<r>{opened}{}</r>", "</e>".repeat(levels))
        };
        let refused_for_scope = |text: &str| {
            matches!(
                refused(text),
                ParseFailure::Unsupported(
                    "an element with more than 1024 namespace declarations in scope"
                )
            )
        };
        assert!(Xml::parse(nested(4, 256).as_bytes()).is_ok());
        assert!(refused_for_scope(&nested(5, 205)));
        // Other attributes are no declarations, however many the elements hold.
        let plain: String = (0..5)
            .map(|level| {
                let attributes: String = (0..1000).map(|i| format!(" a{level}x{i}='u'")).collect();
                format!("<e{attributes}>")
            })
            .collect();
        assert!(Xml::parse(format!("<r>{plain}{}</r>", "</e>".repeat(5)).as_bytes()).is_ok());
        // A sibling's, or an element closed with `/>`, are out of scope again.
        let siblings = format!(
            "<r>{}</r>",
            nested(1, 1000)
                .replace("<r>", "")
                .replace("</r>", "")
                .repeat(2)
        );
        assert!(Xml::parse(siblings.as_bytes()).is_ok());
        let closed: String = (0..2)
            .map(|level| {
                let declared: String = (0..1000)
                    .map(|i| format!(" xmlns:q{level}x{i}='u'"))
                    .collect();
                format!("<s{declared}/>")
            })
            .collect();
        assert!(Xml::parse(format!("<r>{closed}</r>").as_bytes()).is_ok());
        // Quick however many there are, so a run never waits on the parser.
        let started = std::time::Instant::now();
        assert!(refused_for_scope(&nested(200, 100)));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn a_doctype_is_scanned_for_its_name_and_subset() {
        assert_eq!(
            scan_doctype(" r SYSTEM \"r.dtd\">", Version::V1_0),
            ("r", false)
        );
        assert_eq!(
            scan_doctype(" r[<!ENTITY e 'x'>]>", Version::V1_0),
            ("r", true)
        );
        assert_eq!(scan_doctype(" plist>", Version::V1_0), ("plist", false));
        assert_eq!(
            scan_doctype(" r SYSTEM \"a[b\" [ ]>", Version::V1_0),
            ("r", true)
        );
        assert_eq!(
            scan_doctype(" r PUBLIC 'p\"[' \"s\">", Version::V1_0),
            ("r", false)
        );
        assert_eq!(
            scan_doctype(" r SYSTEM \"x\"> [ ", Version::V1_0),
            ("r", false)
        );
    }

    fn syntax_detail(text: &str) -> String {
        match refused(text) {
            ParseFailure::Syntax(detail) => detail,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn the_declaration_is_read_as_xml_gives_it() {
        for (declaration, version) in [
            (
                "<?xml version='1.0' encoding = 'utf-8' standalone='yes'?>",
                Version::V1_0,
            ),
            ("<?xml version=\"1.1\" standalone=\"no\" ?>", Version::V1_1),
            ("<?xml version='1.10'?>", Version::V1_0),
            ("<?xml\tversion='1.0'\nencoding='UTF-8'?>", Version::V1_0),
        ] {
            assert_eq!(
                read_declaration(declaration).unwrap(),
                version,
                "{declaration}"
            );
        }
        for (declaration, detail) in [
            (
                "<?xml version=\"1.0 \"?><r/>",
                "line 1, column 15: the XML declaration names version `1.0 `, not `1.` and digits",
            ),
            (
                "<?xml version='1.0' standalone='YES'?><r/>",
                "line 1, column 32: the XML declaration gives standalone `YES`, not `yes` or `no`",
            ),
            (
                "<?xml encoding='UTF-8' version='1.0'?><r/>",
                "line 1, column 16: the XML declaration must give its version first",
            ),
            (
                "<?xml version='1.0' standalone='yes' encoding='UTF-8'?><r/>",
                "line 1, column 47: the XML declaration gives `encoding`, where only version, \
                 encoding and standalone may follow, in that order",
            ),
            (
                "<?xml version='1.0'encoding='UTF-8'?><r/>",
                "line 1, column 20: the XML declaration needs whitespace before each setting",
            ),
            (
                "<?xml version='1.0' encoding='8bit'?><r/>",
                "line 1, column 30: the XML declaration names encoding `8bit`, which is not an \
                 encoding name",
            ),
            (
                "<?xml version=1.0?><r/>",
                "line 1, column 15: the XML declaration gives a value without quotes",
            ),
            (
                "<?xml version?><r/>",
                "line 1, column 7: the XML declaration gives a setting without `=`",
            ),
        ] {
            assert_eq!(syntax_detail(declaration), detail, "{declaration}");
        }
        // A quoted value cannot pass for a setting.
        assert!(matches!(
            refused("<?xml version=\"1.0encoding='UTF-8'\" encoding=\"ISO-8859-1\"?><r/>"),
            ParseFailure::Syntax(_)
        ));
        assert!(matches!(
            refused("<?xml version='1.0' encoding='ISO-8859-1'?><r/>"),
            ParseFailure::Unsupported(_)
        ));
    }

    #[test]
    fn a_processing_instruction_the_parser_reads_but_xml_forbids_is_refused() {
        for (text, detail) in [
            // The parser refuses an `xml` target itself, at the target.
            (
                "<?XML version='1.0'?><r/>",
                "line 1, column 3: invalid name token",
            ),
            (
                "<r>\n<?xMl version='1.0'?></r>",
                "line 2, column 3: invalid name token",
            ),
            (
                "<?a:b c?><r/>",
                "line 1, column 1: the target of a processing instruction cannot hold a colon",
            ),
            (
                "<r/><?pi+++?>",
                "line 1, column 5: the target of a processing instruction needs whitespace after it",
            ),
        ] {
            assert_eq!(syntax_detail(text), detail, "{text}");
        }
        assert_eq!(
            parse("<?xml-stylesheet href='a'?><r><?pi?><?pi x?></r>"),
            map([("r", leaf(""))])
        );
    }

    #[test]
    fn a_public_identifier_holds_only_what_one_can() {
        assert_eq!(
            syntax_detail("<!DOCTYPE r PUBLIC \"-//A//B[\" \"r.dtd\"><r/>"),
            "line 1, column 28: a public identifier cannot hold `[`"
        );
        assert_eq!(
            parse("<!DOCTYPE r PUBLIC \"-//A//DTD 'B' (1.0)//EN\" 'r.dtd'><r/>"),
            map([
                (
                    "!DOCTYPE",
                    leaf("r PUBLIC \"-//A//DTD 'B' (1.0)//EN\" \"r.dtd\"")
                ),
                ("r", leaf(""))
            ])
        );
    }

    #[test]
    fn names_are_read_by_the_namespaces_rules() {
        for (text, detail) in [
            (
                "<:r/>",
                "line 1, column 2: `:r` is not a namespace name: a colon can only separate a \
                 prefix from a local name",
            ),
            (
                "<r xmlns:xmlns='u'/>",
                "line 1, column 4: the `xmlns` prefix cannot be declared",
            ),
            (
                "<r a='1'\n   xmlns:xmlns='u'/>",
                "line 2, column 4: the `xmlns` prefix cannot be declared",
            ),
            (
                "<a:r xmlns:a='u'><a:s xmlns:a=''/></a:r>",
                "line 1, column 23: XML 1.0 cannot undeclare the namespace prefix `a`",
            ),
        ] {
            assert_eq!(syntax_detail(text), detail, "{text}");
        }
        // XML 1.1 undeclares the prefix, so a name below that uses it is in
        // no namespace.
        let undeclared = "<?xml version='1.1'?><r xmlns:a='u'><s xmlns:a=''><a:t/></s></r>";
        assert!(matches!(refused(undeclared), ParseFailure::Unsupported(_)));
        let on_an_attribute = "<?xml version='1.1'?><r xmlns:a='u'><s xmlns:a='' a:x='1'/></r>";
        assert!(matches!(
            refused(on_an_attribute),
            ParseFailure::Unsupported(_)
        ));
        assert_eq!(
            parse("<?xml version='1.1'?><r xmlns:a='u'><s xmlns:a=''><t/></s><a:t/></r>"),
            map([(
                "r",
                map([
                    ("@xmlns:a", leaf("u")),
                    ("s", map([("@xmlns:a", leaf("")), ("t", leaf(""))])),
                    ("a:t", leaf("")),
                ])
            )])
        );
    }

    /// Whether `r/f`, and `t` inside its first element, came out as lists.
    fn list_and_step(target: &str, merge_keys: &[&str], lists: &[&str]) -> [bool; 2] {
        let [target, _, _] = unified(target, "<r/>", None, merge_keys, lists);
        let f = child(&target, &["r", "f"]);
        let t = match f {
            Node::Array(records) => child(&records[0], &["t"]),
            record => child(record, &["t"]),
        };
        [f, t].map(|node| matches!(node, Node::Array(_)))
    }

    #[test]
    fn an_element_on_the_way_to_a_nested_key_stays_single() {
        let record = "<r><f id='1'><t><id>a</id></t></f></r>";
        assert_eq!(list_and_step(record, &["r/f=t/id"], &[]), [true, false]);
        // `t` carries `id` itself, and would be a list if `f` were not keyed
        // through it.
        assert_eq!(list_and_step(record, &["id"], &[]), [false, true]);
        assert_eq!(list_and_step(record, &["id,t/id"], &[]), [true, false]);
        assert_eq!(
            list_and_step(record, &["r/f=t/id", "t=id"], &[]),
            [true, false]
        );
        // Keyed by its own attribute first, `f` leaves `t` to its own key.
        assert_eq!(
            list_and_step(record, &["r/f=@id,t/id", "t=id"], &[]),
            [true, true]
        );
    }

    #[test]
    fn a_nested_key_reached_through_a_list_is_not_carried() {
        let record = "<r><f><t><id>a</id></t></f></r>";
        assert_eq!(
            list_and_step(record, &["r/f=t/id"], &["r/f/t"]),
            [false, true]
        );
        let repeated = "<r><o><t><id>a</id></t></o><f><t><id>a</id></t><t/></f></r>";
        assert_eq!(list_and_step(repeated, &["r/f=t/id"], &[]), [false, true]);
        // Another candidate can still key it.
        assert_eq!(
            list_and_step(
                "<r><f id='1'><t><id>a</id></t></f></r>",
                &["r/f=t/id,@id"],
                &["r/f/t"]
            ),
            [true, true]
        );
    }

    #[test]
    fn a_global_merge_key_makes_every_element_carrying_it_a_list_below_the_root() {
        let [target, desired, _] = unified(
            "<r id='root'><folder id='app'><device id='d'/></folder><o/></r>",
            "<r id='root'><folder id='mine'/><o><x name='n'/></o></r>",
            None,
            &["@id,@name"],
            &[],
        );
        let is_list = |node: &Node<XmlLeaf>| matches!(node, Node::Array(_));
        assert!(!is_list(child(&target, &["r"])));
        assert!(is_list(child(&target, &["r", "folder"])));
        assert!(is_list(child(&desired, &["r", "folder"])));
        let Node::Array(folders) = child(&target, &["r", "folder"]) else {
            panic!("folder is not a list");
        };
        assert!(is_list(child(&folders[0], &["device"])));
        assert!(!is_list(child(&desired, &["r", "o"])));
        assert!(is_list(child(&desired, &["r", "o", "x"])));
    }
}
