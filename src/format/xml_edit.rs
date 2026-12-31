//! The comment-preserving XML writer. The reconciled result is compared with
//! TARGET element by element, and only what differs is rewritten, as byte-span
//! edits to TARGET's own text: an attribute value in its own quotes, an
//! element's text, an element added beside its siblings or removed with its
//! line. Everything the result leaves alone (comments, processing instructions,
//! indentation, attribute order and quoting, the order of differently named
//! siblings) stays as the app wrote it. The caller re-reads what this writes and
//! refuses a write that would not read back as the result.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use indexmap::IndexMap;

use super::xml::{
    canonical, elements_of, escape_attribute, escape_text, is_space, is_xml_space, line_end,
    push_reference, start_tag, write_element, write_lone_element, written_name, Doctype, Empty,
    Parts, Source, StartTag, Style, Version, XmlLeaf, DOCTYPE_KEY, TEXT_KEY,
};
use super::{Format, Xml};
use crate::error::{Error, Refusal};
use crate::reconcile::{origins, Pairing};
use crate::value::Node;
use crate::warning::{DiagnosticPath, Step};

/// `text`, TARGET without its byte-order mark, edited to hold `result`.
/// `target` is what TARGET was read as, which `text` is parsed again only for
/// where each element sits. `pairing` says which of TARGET's records the
/// merge made each of the result's from.
pub(super) fn apply(
    text: &str,
    target: &Node<XmlLeaf>,
    result: &Node<XmlLeaf>,
    pairing: &Pairing,
) -> Result<String, Error> {
    edit(text, target, result, pairing).map_err(|refusal| Error::UnsafeEdit {
        kind: Xml::KIND,
        refusal,
    })
}

fn edit(
    text: &str,
    target: &Node<XmlLeaf>,
    result: &Node<XmlLeaf>,
    pairing: &Pairing,
) -> Result<String, Refusal> {
    let source = Source::of(text).map_err(|_| refuse("TARGET would not read again"))?;
    let document = source
        .document()
        .map_err(|_| refuse("TARGET would not read again"))?;
    let root = document.root_element();
    let name = written_name(text, root);
    let target_root = target
        .as_map()
        .and_then(|map| map.get(name))
        .ok_or_else(|| refuse("TARGET's root element is not the one it was read with"))?;
    // A document needs a root element, so a result that pruned away TARGET's
    // keeps it, emptied.
    let emptied = Node::Leaf(XmlLeaf(String::new()));
    let mut roots = result
        .as_map()
        .into_iter()
        .flatten()
        .filter(|(key, _)| *key != DOCTYPE_KEY);
    let result_root = match (roots.next(), roots.next()) {
        (None, _) => &emptied,
        (Some((root, element)), None) if root == name => element,
        (Some(_), None) => return Err(refuse("the result's root element is not TARGET's")),
        _ => return Err(refuse("the result has more than one root element")),
    };
    let lines = Lines::new(text, source.version);
    let mut editor = Editor {
        text,
        version: source.version,
        style: Style::of(&lines, &document, source.version),
        lines,
        edits: Vec::new(),
        removed: HashSet::new(),
        removals: Vec::new(),
        pairing: pairing.key(name),
    };
    editor.doctype(
        source.doctype.as_ref(),
        doctype_of(target),
        doctype_of(result),
    );
    let mut path = DiagnosticPath::new();
    path.push(Step::Key(name.to_owned()));
    editor.element(root, target_root, result_root, &mut path)?;
    editor.finish()
}

/// The DOCTYPE `document` holds, as normalized.
fn doctype_of(document: &Node<XmlLeaf>) -> Option<&str> {
    match document.as_map()?.get(DOCTYPE_KEY)? {
        Node::Leaf(XmlLeaf(doctype)) => Some(doctype),
        _ => None,
    }
}

fn refuse(why: &'static str) -> Refusal {
    Refusal::because(why)
}

fn refuse_at(why: &'static str, path: &DiagnosticPath) -> Refusal {
    Refusal::because(why).at(path.clone())
}

/// The edits to one document, applied together by [`Editor::finish`].
struct Editor<'t> {
    text: &'t str,
    /// Which XML `text` is written in.
    version: Version,
    style: Style,
    lines: Lines<'t>,
    /// Replacements of byte ranges of `text`, in the order they were made.
    edits: Vec<(Range<usize>, String)>,
    /// Where each element [`Editor::remove`] removed started, so nothing new
    /// is placed after one.
    removed: HashSet<usize>,
    /// The ranges of the elements removed, taken out of the text by
    /// [`Editor::finish`] once all of them are known.
    removals: Vec<Range<usize>>,
    /// The merge's pairing of what is being edited, when it paired any record there.
    pairing: Option<&'t Pairing>,
}

impl<'t> Editor<'t> {
    /// What goes with the DOCTYPE at `span` when it is removed, by the line ends
    /// `version` reads: its line, when it has the line to itself; the spaces and
    /// tabs before it, when it ends its line; and otherwise those after it, so
    /// what shares its line keeps its place.
    fn doctype_removal(&self, span: Range<usize>) -> Range<usize> {
        let text = self.text;
        let is_blank = |c: char| c == ' ' || c == '\t';
        let before = text[..span.start].trim_end_matches(is_blank);
        let opens_line = before.is_empty()
            || before
                .chars()
                .next_back()
                .is_some_and(|c| line_end(c, "", self.version).is_some());
        let after = text[span.end..].trim_start_matches(is_blank);
        let next_line = after
            .chars()
            .next()
            .and_then(|c| line_end(c, &after[c.len_utf8()..], self.version));
        match next_line {
            Some(next_line) if opens_line => before.len()..text.len() - next_line.len(),
            Some(_) => before.len()..span.end,
            None => span.start..text.len() - after.len(),
        }
    }

    /// Edits TARGET's DOCTYPE, at `span` when it has one, from `target` to
    /// `result`: replaced where both hold one, removed with its line when that
    /// holds nothing else, or added on a line of its own after the XML
    /// declaration, or at the start of a document without one.
    fn doctype(&mut self, span: Option<&Doctype>, target: Option<&str>, result: Option<&str>) {
        if target == result {
            return;
        }
        match (span, result) {
            (Some(Doctype { span, .. }), Some(result)) => {
                self.replace(span.clone(), format!("<!DOCTYPE {result}>"));
            }
            (Some(Doctype { span, .. }), None) => {
                let removed = self.doctype_removal(span.clone());
                self.replace(removed, String::new());
            }
            (None, Some(result)) => {
                // Not the style's: a root written on one line below a prolog on
                // lines of its own leaves that empty.
                let newline = match self.lines.starts.len() {
                    1 => "",
                    _ => self.lines.commonest_end(),
                };
                let declaration_end = self
                    .text
                    .strip_prefix("<?xml")
                    .filter(|after| after.starts_with(is_xml_space))
                    .and_then(|_| self.text.find("?>"))
                    .map(|end| end + "?>".len());
                match declaration_end {
                    Some(end) => self.insert(end, format!("{newline}<!DOCTYPE {result}>")),
                    None => self.insert(0, format!("<!DOCTYPE {result}>{newline}")),
                }
            }
            (None, None) => {}
        }
    }

    fn replace(&mut self, range: Range<usize>, with: String) {
        self.edits.push((range, with));
    }

    fn insert(&mut self, at: usize, with: String) {
        self.replace(at..at, with);
    }

    /// `text` with every edit made. Edits at one offset are made in the order
    /// they were asked for, an insertion before a replacement starting there.
    fn finish(mut self) -> Result<String, Refusal> {
        self.edited(0..self.text.len())
    }

    /// `span` of `text` with the edits made so far, all of them in it.
    fn edited(&mut self, span: Range<usize>) -> Result<String, Refusal> {
        self.take_out_removals();
        self.edits
            .sort_by_key(|(range, _)| (range.start, range.end));
        let mut out = String::with_capacity(span.len());
        let mut cursor = span.start;
        for (range, with) in &self.edits {
            if range.start < cursor {
                return Err(refuse("two edits would overlap"));
            }
            out.push_str(&self.text[cursor..range.start]);
            out.push_str(with);
            cursor = range.end;
        }
        out.push_str(&self.text[cursor..span.end]);
        Ok(out)
    }

    /// `element`'s own text, edited to hold `result`, for writing it elsewhere.
    fn moved(
        &mut self,
        element: roxmltree::Node<'_, 't>,
        original: &Node<XmlLeaf>,
        result: &Node<XmlLeaf>,
        path: &mut DiagnosticPath,
    ) -> Result<String, Refusal> {
        let edits = std::mem::take(&mut self.edits);
        let removals = std::mem::take(&mut self.removals);
        self.element(element, original, result, path)?;
        let moved = self.edited(element.range());
        self.edits = edits;
        self.removals = removals;
        moved
    }

    /// Edits `element`, which TARGET read as `original`, to hold `result`,
    /// leaving it alone where it already does.
    fn element(
        &mut self,
        element: roxmltree::Node<'_, 't>,
        original: &Node<XmlLeaf>,
        result: &Node<XmlLeaf>,
        path: &mut DiagnosticPath,
    ) -> Result<(), Refusal> {
        let text = self.text;
        if canonical(original) == canonical(result) {
            return Ok(());
        }
        let tag = start_tag(text, self.version, element)
            .map_err(|_| refuse_at("an element of TARGET would not read again", path))?;
        let parts = Parts::of(result, path)?;
        self.attributes(&tag, &parts);
        let indent = self.lines.indent(element.range().start);
        if tag.self_closing {
            if parts.has_content() {
                let content = self.content(&parts, &indent, path)?;
                self.replace(
                    tag.attributes_end..tag.end,
                    format!(">{content}</{}>", tag.name),
                );
            }
            return Ok(());
        }
        let end_tag = text[..element.range().end]
            .rfind("</")
            .filter(|&at| at >= tag.end)
            .ok_or_else(|| refuse_at("an element of TARGET has no end tag", path))?;
        let children: Vec<roxmltree::Node<'_, 't>> = element
            .children()
            .filter(roxmltree::Node::is_element)
            .collect();
        let asides: Vec<Range<usize>> = element
            .children()
            .filter(|child| child.is_comment() || child.is_pi())
            .map(|child| child.range())
            .collect();
        let was = text_of(original);
        if parts.children.is_empty() {
            if children.is_empty() && was == parts.text {
                return Ok(());
            }
            if !parts.text.is_empty() {
                let target = children.is_empty().then_some(was);
                self.text(tag.end..end_tag, &asides, target, parts.text);
            } else if asides.is_empty() {
                let empty = self.style.empty_tail(tag.name);
                self.replace(tag.attributes_end..element.range().end, empty);
            } else if was.is_empty() && self.lines.starts_line(end_tag) {
                for child in children {
                    self.remove(child);
                }
            } else {
                self.replace(tag.end..end_tag, self.joined(&asides));
            }
            return Ok(());
        }
        if children.is_empty() {
            let child_indent = match asides.first() {
                Some(aside) if self.lines.starts_line(aside.start) => {
                    self.lines.indent(aside.start)
                }
                _ => format!("{indent}{}", self.style.unit),
            };
            let added = self.child_lines(&parts, &child_indent, path)?;
            let newline = self.style.newline;
            if asides.is_empty() || !was.is_empty() {
                let mut content = newline.to_owned();
                for aside in asides {
                    content += &format!("{child_indent}{}{newline}", &text[aside]);
                }
                self.replace(tag.end..end_tag, content + &added + &indent);
            } else if self.lines.starts_line(end_tag) {
                self.insert(self.lines.start_of(end_tag), added);
            } else {
                self.insert(end_tag, format!("{newline}{added}{indent}"));
            }
            return Ok(());
        }
        let originals = Parts::of(original, path)?;
        self.children(&children, &originals, end_tag, &parts, &indent, path)
    }

    /// Edits `tag`'s attributes to `parts`': a changed value in its own quotes,
    /// a dropped one with the whitespace before it, a new one after the last.
    fn attributes(&mut self, tag: &StartTag<'_>, parts: &Parts<'_>) {
        for attribute in &tag.attributes {
            match parts
                .attributes
                .iter()
                .find(|(name, _)| *name == attribute.name)
            {
                Some((_, value)) if *value != attribute.value => {
                    let mut escaped = String::new();
                    escape_attribute(&mut escaped, value, attribute.quote);
                    self.replace(attribute.value_span.clone(), escaped);
                }
                Some(_) => {}
                None => self.replace(attribute.span.clone(), String::new()),
            }
        }
        let quote = tag
            .attributes
            .first()
            .map_or(self.style.quote, |attribute| attribute.quote);
        for (name, value) in &parts.attributes {
            if tag
                .attributes
                .iter()
                .any(|attribute| attribute.name == *name)
            {
                continue;
            }
            let mut written = format!(" {name}={quote}");
            escape_attribute(&mut written, value, quote);
            written.push(quote);
            self.insert(tag.attributes_end, written);
        }
    }

    /// Writes `new` as the text of an element whose content is at `content`, keeping
    /// the comments and processing instructions in it, `asides`. `was` is the text it
    /// held, or `None` where it held elements. The new text takes the old one's place
    /// where that is one run between them, and otherwise stands beside them all.
    ///
    /// Whitespace after the text is layout beside a comment, so text that ends in
    /// some ends in a character reference there.
    fn text(
        &mut self,
        content: Range<usize>,
        asides: &[Range<usize>],
        was: Option<&str>,
        new: &str,
    ) {
        let is_space = |c| is_space(c, self.version);
        let mut written = String::new();
        escape_text(&mut written, new);
        if asides.is_empty() {
            self.replace(content, written);
            return;
        }
        if let Some(last) = written.chars().next_back().filter(|c| is_space(*c)) {
            written.pop();
            push_reference(&mut written, last);
        }
        let starts = std::iter::once(content.start).chain(asides.iter().map(|aside| aside.end));
        let ends = asides.iter().map(|aside| aside.start).chain([content.end]);
        let runs: Vec<Range<usize>> = starts
            .zip(ends)
            .map(|(start, end)| {
                let run = &self.text[start..end];
                let end = start + run.trim_end_matches(is_space).len();
                (end - self.text[start..end].trim_start_matches(is_space).len())..end
            })
            .filter(|run| !run.is_empty())
            .collect();
        let leads = |text: &str| text.starts_with(is_space);
        match (runs.as_slice(), was) {
            ([run], Some(was)) if !leads(was) && !leads(new) => self.replace(run.clone(), written),
            (runs, _) => {
                let asides_first =
                    was.is_none() || runs.first().is_none_or(|run| asides[0].start < run.start);
                let asides = self.joined(asides);
                let content_now = if asides_first && !leads(new) {
                    asides + &written
                } else {
                    written + &asides
                };
                self.replace(content, content_now);
            }
        }
    }

    /// The text of `ranges`, one after the other.
    fn joined(&self, ranges: &[Range<usize>]) -> String {
        ranges
            .iter()
            .map(|range| &self.text[range.clone()])
            .collect()
    }

    /// `parts`' child elements at `indent`, one per line, with their line ends.
    fn child_lines(
        &self,
        parts: &Parts<'_>,
        indent: &str,
        path: &mut DiagnosticPath,
    ) -> Result<String, Refusal> {
        let mut lines = String::new();
        for (name, elements) in &parts.children {
            write_element(&mut lines, name, elements, indent, &self.style, path)?;
        }
        Ok(lines)
    }

    /// `parts`' content as it goes between a start and an end tag indented by
    /// `indent`: its text, or its child elements a level deeper, one per line.
    fn content(
        &self,
        parts: &Parts<'_>,
        indent: &str,
        path: &mut DiagnosticPath,
    ) -> Result<String, Refusal> {
        if parts.children.is_empty() {
            let mut content = String::new();
            escape_text(&mut content, parts.text);
            return Ok(content);
        }
        let child_indent = format!("{indent}{}", self.style.unit);
        let lines = self.child_lines(parts, &child_indent, path)?;
        Ok(format!("{}{lines}{indent}", self.style.newline))
    }

    /// Edits the child elements of an element that keeps some, name by name.
    /// `originals` is what TARGET read the element as. A name new to TARGET goes after
    /// the last child that stays, or before `end_tag` when none does.
    fn children(
        &mut self,
        children: &[roxmltree::Node<'_, 't>],
        originals: &Parts<'_>,
        end_tag: usize,
        parts: &Parts<'_>,
        indent: &str,
        path: &mut DiagnosticPath,
    ) -> Result<(), Refusal> {
        let text = self.text;
        // Children written on one line with their parent take a new sibling on
        // that line too.
        let (child_indent, separator) = match children
            .iter()
            .find(|child| self.lines.starts_line(child.range().start))
        {
            Some(child) => {
                let child_indent = self.lines.indent(child.range().start);
                let separator = format!("{}{child_indent}", self.style.newline);
                (child_indent, separator)
            }
            None => (format!("{indent}{}", self.style.unit), String::new()),
        };
        let mut groups: IndexMap<&str, Vec<roxmltree::Node<'_, 't>>> = IndexMap::new();
        for child in children {
            groups
                .entry(written_name(text, *child))
                .or_default()
                .push(*child);
        }
        let kept: HashSet<&str> = parts.children.iter().map(|(name, _)| *name).collect();
        let read: HashMap<&str, &Node<XmlLeaf>> = originals.children.iter().copied().collect();
        for (name, results) in &parts.children {
            if let Some(elements) = groups.get(name) {
                path.push(Step::Key((*name).to_owned()));
                let read = read
                    .get(name)
                    .copied()
                    .filter(|read| elements_of(read).len() == elements.len())
                    .ok_or_else(|| {
                        refuse_at("TARGET's elements are not the ones it was read with", path)
                    })?;
                let group = Group {
                    elements,
                    read,
                    results,
                };
                let outer = self.pairing;
                self.pairing = outer.and_then(|pairing| pairing.key(name));
                self.group(name, &group, &child_indent, &separator, path)?;
                self.pairing = outer;
                path.pop();
            }
        }
        for (name, elements) in &groups {
            if !kept.contains(name) {
                for element in elements {
                    self.remove(*element);
                }
            }
        }
        let last_kept = children
            .iter()
            .rev()
            .find(|child| !self.removed.contains(&child.range().start))
            .map(|child| self.after(child.range().end));
        for (name, results) in &parts.children {
            if groups.contains_key(name) {
                continue;
            }
            path.push(Step::Key((*name).to_owned()));
            for result in elements_of(results) {
                let written = self.render(name, result, &child_indent, path)?;
                match last_kept {
                    Some(at) => self.insert(at, format!("{separator}{written}")),
                    None if self.lines.starts_line(end_tag) => {
                        let line = self.lines.start_of(end_tag);
                        self.insert(
                            line,
                            format!("{child_indent}{written}{}", self.style.newline),
                        );
                    }
                    None => self.insert(end_tag, format!("{separator}{written}")),
                }
            }
            path.pop();
        }
        Ok(())
    }

    /// Edits the elements TARGET holds of one name to the result's. An equal one
    /// stays where it is. One that changed is edited in place, where the reconcile
    /// merged it by its key, or where it is no list and so the only one: nothing says
    /// which element of a list matched by value one was. One left over is removed, and
    /// a new one takes the place of one removed there, or goes after the one before it
    /// in the result. A result that orders the ones it keeps otherwise than TARGET is
    /// written as a whole, in place of the first.
    fn group(
        &mut self,
        name: &str,
        group: &Group<'_, '_, 't>,
        child_indent: &str,
        separator: &str,
        path: &mut DiagnosticPath,
    ) -> Result<(), Refusal> {
        let originals = group.elements;
        let (read, results) = (elements_of(group.read), elements_of(group.results));
        let original_forms = Forms::of(read);
        let result_forms = Forms::of(results);
        let pairing = self.pairing;
        let is_list = matches!(group.read, Node::Array(_));
        let mut paired = origins(pairing, &original_forms.0, &result_forms.0);
        if let (false, [_], [original]) = (is_list, read, paired.as_mut_slice()) {
            *original = Some(0);
        }
        // What is below a lone element is in the same pairing as it.
        let below = |result: usize| {
            if is_list {
                pairing.and_then(|pairing| pairing.below(result))
            } else {
                pairing
            }
        };
        let mut left: BTreeSet<usize> = (0..originals.len()).collect();
        for original in paired.iter().flatten() {
            left.remove(original);
        }
        let places = places_between(&paired, &mut left);
        let changed: Vec<bool> = paired
            .iter()
            .zip(&result_forms.0)
            .map(|(original, form)| original.is_some_and(|o| original_forms.0[o] != *form))
            .collect();
        // Each level of the recursion below would otherwise hold these copies of
        // the whole subtree under it: a file 256 elements deep took gigabytes.
        drop((original_forms, result_forms));
        if !paired.iter().flatten().is_sorted() {
            let mut written = String::new();
            for (i, result) in results.iter().enumerate() {
                if i > 0 {
                    written.push_str(separator);
                }
                path.push(Step::Index(i));
                let element = match paired[i] {
                    Some(original) => {
                        self.pairing = below(i);
                        self.moved(originals[original], &read[original], result, path)?
                    }
                    None => self.render(name, result, child_indent, path)?,
                };
                path.pop();
                written.push_str(&element);
            }
            self.replace(originals[0].range(), written);
            for original in &originals[1..] {
                self.remove(*original);
            }
            return Ok(());
        }
        // A refusal names a lone element without an index.
        let repeated = results.len() > 1 || originals.len() > 1;
        let first = paired.iter().flatten().next().copied().unwrap_or(0);
        let mut last = None;
        for (i, result) in results.iter().enumerate() {
            if repeated {
                path.push(Step::Index(i));
            }
            if let Some(original) = paired[i] {
                last = Some(original);
                if changed[i] {
                    self.pairing = below(i);
                    self.element(originals[original], &read[original], result, path)?;
                }
            } else {
                let written = self.render(name, result, child_indent, path)?;
                if let Some(&place) = places.get(&i) {
                    last = Some(place);
                    self.replace(originals[place].range(), written);
                } else if let Some(before) = last {
                    let at = self.after(originals[before].range().end);
                    self.insert(at, format!("{separator}{written}"));
                } else {
                    let at = originals[first].range().start;
                    self.insert(at, format!("{written}{separator}"));
                }
            }
            if repeated {
                path.pop();
            }
        }
        for original in left {
            self.remove(originals[original]);
        }
        Ok(())
    }

    /// `node` written as the element `name` at `indent`, without that first
    /// indent or the last line end, for splicing beside an element already on
    /// its line.
    fn render(
        &self,
        name: &str,
        node: &Node<XmlLeaf>,
        indent: &str,
        path: &mut DiagnosticPath,
    ) -> Result<String, Refusal> {
        let mut written = String::new();
        write_lone_element(&mut written, name, node, indent, &self.style, path)?;
        let written = written.strip_prefix(indent).unwrap_or(&written);
        Ok(written
            .strip_suffix(self.style.newline)
            .unwrap_or(written)
            .to_owned())
    }

    /// Where something placed after an element ending at `end` goes: after the
    /// comments that close its line, which are about it, or at `end`.
    fn after(&self, end: usize) -> usize {
        let line_rest = self.lines.rest_of_line(end);
        let mut rest = line_rest;
        let mut at = end;
        while let Some(comment) = rest.trim_start_matches([' ', '\t']).strip_prefix("<!--") {
            let Some(close) = comment.find("-->") else {
                break;
            };
            rest = &comment[close + 3..];
            at = end + line_rest.len() - rest.len();
        }
        at
    }

    /// Removes `element`, once every removal is known (see
    /// [`Editor::take_out_removals`]).
    fn remove(&mut self, element: roxmltree::Node<'_, 't>) {
        let range = element.range();
        self.removed.insert(range.start);
        self.removals.push(range);
    }

    /// Edits out each run of removed elements that stand on one line with only
    /// spaces and tabs between them, as one. A run alone on its line goes with
    /// the line. One that opens its line keeps the line's indentation for what
    /// follows it there, going with the spaces after it, unless an end tag
    /// follows, which moves up to close the line before. Any other run goes with
    /// the whitespace before it, or with none there, the spaces and tabs after
    /// it.
    fn take_out_removals(&mut self) {
        let text = self.text;
        let mut removals = std::mem::take(&mut self.removals);
        removals.sort_by_key(|range| range.start);
        let mut runs: Vec<Range<usize>> = Vec::new();
        for range in removals {
            match runs.last_mut() {
                Some(run)
                    if text[run.end..range.start]
                        .chars()
                        .all(|c| c == ' ' || c == '\t') =>
                {
                    run.end = range.end;
                }
                _ => runs.push(range),
            }
        }
        // Where the last removal ended: the whitespace one takes from before it
        // stops there, so two never overlap.
        let mut taken = 0;
        for Range { start, end } in runs {
            let removed = self.removal(start, end, taken);
            taken = removed.end;
            self.replace(removed, String::new());
        }
    }

    /// What goes with the run of removed elements from `start` to `end`, none
    /// of it before `taken` (see [`Editor::take_out_removals`]).
    fn removal(&self, start: usize, end: usize, taken: usize) -> Range<usize> {
        let text = self.text;
        if self.lines.starts_line(start) {
            let line_rest = self.lines.rest_of_line(end);
            if let Some(next_line) = self
                .lines
                .next_start(end)
                .filter(|_| line_rest.chars().all(|c| is_space(c, self.version)))
            {
                return self.lines.start_of(start).max(taken)..next_line;
            }
            let after_space = line_rest.trim_start_matches([' ', '\t']);
            if !after_space.starts_with("</") {
                return start..end + line_rest.len() - after_space.len();
            }
        }
        let before = text[..start]
            .trim_end_matches(|c| is_space(c, self.version))
            .len()
            .max(taken);
        if before < start {
            return before..end;
        }
        let line_rest = self.lines.rest_of_line(end);
        start..end + line_rest.len() - line_rest.trim_start_matches([' ', '\t']).len()
    }
}

/// For each result that has no original in `paired`, the first of `left` that stands
/// between those of its neighbours, taken out of `left`: the place of one that went
/// where it came.
fn places_between(paired: &[Option<usize>], left: &mut BTreeSet<usize>) -> HashMap<usize, usize> {
    // For each result, the original of the next one paired.
    let mut before = vec![usize::MAX; paired.len()];
    for i in (1..paired.len()).rev() {
        before[i - 1] = paired[i].unwrap_or(before[i]);
    }
    let mut places = HashMap::new();
    let mut after = 0;
    for (i, (original, before)) in paired.iter().zip(before).enumerate() {
        let place = match original {
            Some(original) => Some(*original),
            None if after < before => left.range(after..before).next().copied(),
            None => None,
        };
        let Some(place) = place else {
            continue;
        };
        if left.remove(&place) {
            places.insert(i, place);
        }
        after = place + 1;
    }
    places
}

/// The canonical forms of a group's elements, which [`Editor::group`] pairs
/// them by. Each copies the whole subtree under its element, so they must not
/// live across the recursion into it; tests count how many are alive.
struct Forms(Vec<Node<XmlLeaf>>);

impl Forms {
    fn of(nodes: &[Node<XmlLeaf>]) -> Forms {
        #[cfg(test)]
        forms_alive::add(nodes.len());
        Forms(nodes.iter().map(canonical).collect())
    }
}

#[cfg(test)]
impl Drop for Forms {
    fn drop(&mut self) {
        forms_alive::remove(self.0.len());
    }
}

/// How many [`Forms`] this thread holds, and the most it has held at once.
#[cfg(test)]
mod forms_alive {
    use std::cell::Cell;

    thread_local! {
        static ALIVE: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }

    pub(super) fn add(count: usize) {
        ALIVE.with(|alive| {
            let (now, most) = alive.get();
            alive.set((now + count, most.max(now + count)));
        });
    }

    pub(super) fn remove(count: usize) {
        ALIVE.with(|alive| {
            let (now, most) = alive.get();
            alive.set((now - count, most));
        });
    }

    /// The most held at once since the last call.
    pub(super) fn take_most() -> usize {
        ALIVE.with(|alive| {
            let (now, most) = alive.get();
            alive.set((now, now));
            most
        })
    }
}

/// The elements of one name an element holds in TARGET, as [`Editor::group`]
/// edits them: where each sits, what TARGET read them as, a list in the same order
/// or a lone element, and the result's.
struct Group<'g, 'r, 't> {
    elements: &'g [roxmltree::Node<'g, 't>],
    read: &'r Node<XmlLeaf>,
    results: &'r Node<XmlLeaf>,
}

/// The text an element as TARGET was read holds: a leaf's, or a
/// map's `#text`.
fn text_of(element: &Node<XmlLeaf>) -> &str {
    match element {
        Node::Leaf(XmlLeaf(text)) => text,
        Node::Map(map) => match map.get(TEXT_KEY) {
            Some(Node::Leaf(XmlLeaf(text))) => text,
            _ => "",
        },
        Node::Array(_) => "",
    }
}

/// Where each line of a text starts, so the line an offset is on is found
/// without scanning back through the text.
struct Lines<'t> {
    text: &'t str,
    version: Version,
    starts: Vec<usize>,
    /// Each line end, as written.
    ends: Vec<&'t str>,
}

impl<'t> Lines<'t> {
    /// `text`'s lines, ended where `version` ends one: at a line feed, a
    /// carriage return and a line feed, or a carriage return alone, and in XML
    /// 1.1 at a NEL or U+2028 too.
    fn new(text: &'t str, version: Version) -> Lines<'t> {
        let (mut starts, mut ends) = (vec![0], Vec::new());
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let at = text.len() - rest.len();
            rest = &rest[c.len_utf8()..];
            if let Some(after) = line_end(c, rest, version) {
                let next = text.len() - after.len();
                starts.push(next);
                ends.push(&text[at..next]);
                rest = after;
            }
        }
        Lines {
            text,
            version,
            starts,
            ends,
        }
    }

    /// The line end most of the lines end with, a line feed where none does.
    fn commonest_end(&self) -> &'static str {
        const ENDS: [&str; 6] = ["\n", "\r\n", "\r", "\u{85}", "\r\u{85}", "\u{2028}"];
        ENDS.into_iter()
            .max_by_key(|end| {
                let count = self.ends.iter().filter(|written| *written == end).count();
                (count, *end == "\n")
            })
            .unwrap_or("\n")
    }

    /// Where the line `at` is on starts.
    fn start_of(&self, at: usize) -> usize {
        self.starts[self.starts.partition_point(|&start| start <= at) - 1]
    }

    /// Where the line after the one `at` is on starts, if there is one.
    fn next_start(&self, at: usize) -> Option<usize> {
        self.starts
            .get(self.starts.partition_point(|&start| start <= at))
            .copied()
    }

    /// The text from `at` through the end of its line, line end included.
    fn rest_of_line(&self, at: usize) -> &'t str {
        &self.text[at..self.next_start(at).unwrap_or(self.text.len())]
    }

    /// Whether only whitespace stands between the start of `at`'s line and
    /// `at`.
    fn starts_line(&self, at: usize) -> bool {
        self.text[self.start_of(at)..at]
            .chars()
            .all(|c| is_space(c, self.version))
    }

    /// The spaces and tabs the line `at` is on opens with.
    fn indent(&self, at: usize) -> String {
        self.text[self.start_of(at)..]
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .collect()
    }
}

impl Style {
    /// How `text` is already written, for what an edit adds to it: the
    /// indentation one level adds, its line ending, how it closes an empty
    /// element and how it quotes an attribute.
    fn of(lines: &Lines<'_>, document: &roxmltree::Document<'_>, version: Version) -> Style {
        let text = lines.text;
        let mut style = Style {
            newline: lines.commonest_end(),
            ..Style::default()
        };
        let elements = || document.descendants().filter(roxmltree::Node::is_element);
        // A document whose elements all share a line, minified, takes what is
        // added on that line too.
        let below_root = || elements().skip(1);
        if below_root().next().is_some()
            && !below_root().any(|element| lines.starts_line(element.range().start))
        {
            style.newline = "";
            style.unit = String::new();
        } else if let Some(unit) = elements().find_map(|element| {
            let child = element.first_element_child()?;
            let (start, child_start) = (element.range().start, child.range().start);
            if !lines.starts_line(start) || !lines.starts_line(child_start) {
                return None;
            }
            let (outer, inner) = (lines.indent(start), lines.indent(child_start));
            inner
                .strip_prefix(outer.as_str())
                .filter(|unit| !unit.is_empty())
                .map(str::to_owned)
        }) {
            style.unit = unit;
        }
        let tags: Vec<(StartTag<'_>, usize)> = elements()
            .filter_map(|element| {
                Some((start_tag(text, version, element).ok()?, element.range().end))
            })
            .collect();
        if let Some(quote) = tags
            .iter()
            .find_map(|(tag, _)| tag.attributes.first().map(|attribute| attribute.quote))
        {
            style.quote = quote;
        }
        let paired_empty = tags
            .iter()
            .any(|(tag, end)| !tag.self_closing && text[tag.end..*end].starts_with("</"));
        style.empty = match tags.iter().find(|(tag, _)| tag.self_closing) {
            Some((tag, _)) if text[..tag.end - 2].ends_with(' ') => Empty::SpaceSlash,
            Some(_) => Empty::Slash,
            None if paired_empty => Empty::Pair,
            None => Empty::Slash,
        };
        style
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use crate::format::{Format, InputPaths, Xml};
    use crate::reconcile::MergeKeys;
    use crate::test_support::{merged, within_a_minute};

    fn read(text: &str) -> Node<XmlLeaf> {
        Xml::parse(text.as_bytes()).unwrap()
    }

    /// `target` edited to hold what `result` reads as, its records matched by an
    /// attribute `id` or `n`.
    fn edited(target: &str, result: &str) -> String {
        edited_by(&["@id,@n"], target, result)
    }

    /// [`edited`] with each of `merge_keys` a `--merge-key`. The result is what a run
    /// comes to whose BASE is TARGET.
    fn edited_by(merge_keys: &[&str], text: &str, result: &str) -> String {
        let keys: Vec<String> = merge_keys.iter().map(|key| (*key).to_owned()).collect();
        let (mut target, mut desired) = (read(text), read(result));
        let paths = InputPaths {
            target: Path::new("TARGET"),
            desired: Path::new("DESIRED"),
        };
        let keys = MergeKeys::parse(&keys, "/").unwrap();
        Xml::unify(&keys, &Vec::new(), &paths, &mut target, &mut desired, None)
            .unwrap_or_else(|error| panic!("{error}"));
        let (merged, pairing) = merged(&target, &desired, Some(&target), merge_keys, "/");
        assert_eq!(canonical(&merged), canonical(&desired));
        apply(text, &target, &merged, &pairing).unwrap_or_else(|error| panic!("{error}"))
    }

    const SYNCTHING: &str = "<configuration version=\"37\">\n    \
        <!-- written by syncthing -->\n    \
        <folder id=\"a\" label='Sync' path=\"~/Sync\">\n        \
        <device id=\"D1\"></device>\n        \
        <minDiskFree unit=\"%\">1</minDiskFree>\n    \
        </folder>\n    \
        <device id=\"D1\" name=\"laptop\"></device>\n    \
        <options>\n        \
        <listenAddress>default</listenAddress>\n    \
        </options>\n\
        </configuration>\n";

    #[test]
    fn an_unchanged_document_is_left_byte_for_byte() {
        assert_eq!(edited(SYNCTHING, SYNCTHING), SYNCTHING);
    }

    #[test]
    fn a_changed_attribute_keeps_its_quotes_and_everything_else() {
        let result = SYNCTHING
            .replace("label='Sync'", "label='Mine'")
            .replace("unit=\"%\">1<", "unit=\"%\">2<");
        assert_eq!(edited(SYNCTHING, &result), result);
        let quoted = SYNCTHING.replace("label='Sync'", "label=\"it's\"");
        assert_eq!(
            edited(SYNCTHING, &quoted),
            SYNCTHING.replace("label='Sync'", "label='it&apos;s'")
        );
    }

    #[test]
    fn attributes_are_added_after_the_last_and_removed_with_their_space() {
        let result = SYNCTHING
            .replace(" label='Sync'", "")
            .replace("name=\"laptop\">", "name=\"laptop\" paused=\"true\">");
        assert_eq!(edited(SYNCTHING, &result), result);
    }

    #[test]
    fn a_new_element_takes_its_siblings_indent_and_a_removed_one_its_line() {
        let added = SYNCTHING.replace(
            "<listenAddress>default</listenAddress>\n",
            "<listenAddress>default</listenAddress>\n        <relays>true</relays>\n",
        );
        assert_eq!(edited(SYNCTHING, &added), added);
        let removed = SYNCTHING.replace("    <device id=\"D1\" name=\"laptop\"></device>\n", "");
        assert_eq!(edited(SYNCTHING, &removed), removed);
    }

    #[test]
    fn a_new_record_goes_after_the_one_before_it_and_new_children_indent_a_level() {
        let target = "<r>\n\t<f id=\"a\"/>\n\t<x/>\n\t<f id=\"c\"/>\n</r>";
        assert_eq!(
            edited(target, "<r><f id=\"a\"/><f id=\"b\"/><x/><f id=\"c\"/></r>"),
            "<r>\n\t<f id=\"a\"/>\n\t<f id=\"b\"/>\n\t<x/>\n\t<f id=\"c\"/>\n</r>"
        );
        assert_eq!(
            edited(target, "<r><f id=\"a\"><d/></f><x/><f id=\"c\"/></r>"),
            "<r>\n\t<f id=\"a\">\n\t\t<d/>\n\t</f>\n\t<x/>\n\t<f id=\"c\"/>\n</r>"
        );
    }

    #[test]
    fn a_reordered_group_is_written_whole_in_place_of_the_first() {
        let target = "<r>\n  <f id=\"a\"/>\n  <!-- c -->\n  <x/>\n  <f id=\"b\"/>\n</r>";
        assert_eq!(
            edited(target, "<r><f id=\"b\"/><f id=\"a\"/><x/></r>"),
            "<r>\n  <f id=\"b\"/>\n  <f id=\"a\"/>\n  <!-- c -->\n  <x/>\n</r>"
        );
    }

    #[test]
    fn text_is_replaced_and_an_empty_element_takes_the_documents_style() {
        let target = "<r>\n  <a x=\"1\" />\n  <b><![CDATA[<old>]]></b>\n  <c>full</c>\n</r>";
        assert_eq!(
            edited(target, "<r><a x=\"1\">new</a><b>&lt;new&gt;</b><c/></r>"),
            "<r>\n  <a x=\"1\">new</a>\n  <b>&lt;new&gt;</b>\n  <c />\n</r>"
        );
        let go = "<r>\n    <a></a>\n    <b>x</b>\n</r>\n";
        assert_eq!(
            edited(go, "<r><a/><b/><n><m/></n></r>"),
            "<r>\n    <a></a>\n    <b></b>\n    <n>\n        <m></m>\n    </n>\n</r>\n"
        );
    }

    #[test]
    fn crlf_documents_get_crlf_lines() {
        let target = "<r>\r\n  <a>1</a>\r\n</r>\r\n";
        assert_eq!(
            edited(target, "<r><a>1</a><b>2</b></r>"),
            "<r>\r\n  <a>1</a>\r\n  <b>2</b>\r\n</r>\r\n"
        );
    }

    #[test]
    fn a_one_line_document_stays_on_one_line() {
        assert_eq!(
            edited("<r><a>1</a></r>", "<r><a>1</a><b><c/></b></r>"),
            "<r><a>1</a><b><c/></b></r>"
        );
    }

    #[test]
    fn interleaved_names_keep_their_places() {
        let target = "<r>\n  <a>1</a>\n  <b/>\n  <a>2</a>\n</r>";
        assert_eq!(
            edited(target, "<r><a>1</a><b/><a>3</a></r>"),
            "<r>\n  <a>1</a>\n  <b/>\n  <a>3</a>\n</r>"
        );
    }

    #[test]
    fn a_result_with_no_root_empties_targets() {
        assert_eq!(
            apply(
                "<!-- k -->\n<r>\n  <a>1</a>\n</r>\n",
                &read("<r><a>1</a></r>"),
                &Node::empty_map(),
                &Pairing::default()
            )
            .unwrap(),
            "<!-- k -->\n<r/>\n"
        );
    }

    #[test]
    fn what_the_result_leaves_alone_keeps_its_spelling() {
        let target = "<r>\n  <a x=\"&#65;\" y=\"1\"><![CDATA[<v>]]></a>\n</r>";
        assert_eq!(
            edited(target, "<r><a x=\"A\" y=\"2\">&lt;v&gt;</a></r>"),
            "<r>\n  <a x=\"&#65;\" y=\"2\"><![CDATA[<v>]]></a>\n</r>"
        );
    }

    #[test]
    fn a_value_is_escaped_for_the_quotes_it_sits_in() {
        let target = "<r a='1' b=\"1\"/>";
        assert_eq!(
            edited(target, "<r a=\"x&quot;y&apos;z\" b=\"x&quot;y&apos;z\"/>"),
            "<r a='x\"y&apos;z' b=\"x&quot;y'z\"/>"
        );
    }

    #[test]
    fn a_removed_element_takes_the_whitespace_before_it_and_leaves_its_neighbours() {
        let target = "<r>\n  <a/><b/>\n  <c/>  <!-- c -->\n  <d/>\n</r>";
        assert_eq!(
            edited(target, "<r><a/><d/></r>"),
            "<r>\n  <a/>\n  <!-- c -->\n  <d/>\n</r>"
        );
    }

    #[test]
    fn a_new_child_of_an_empty_element_indents_by_the_documents_unit() {
        let target = "<r><p>\n      <c/>\n  </p>\n  <e/>\n</r>";
        assert_eq!(
            edited(target, "<r><p><c/></p><e><f/></e></r>"),
            "<r><p>\n      <c/>\n  </p>\n  <e>\n    <f/>\n  </e>\n</r>"
        );
    }

    #[test]
    fn a_removed_element_opening_its_line_leaves_what_follows_on_that_line() {
        assert_eq!(
            edited("<r>\n  <k/>\n  <a/> <b/>\n</r>", "<r><k/><b/></r>"),
            "<r>\n  <k/>\n  <b/>\n</r>"
        );
        assert_eq!(
            edited("<r>\n  <k/>\n  <a/> <x/>\t<b/>\n</r>", "<r><k/><b/></r>"),
            "<r>\n  <k/>\n  <b/>\n</r>"
        );
        assert_eq!(
            edited("<r>\n  <k/>\n  <a/> <b/> <c/></r>", "<r><k/><c/></r>"),
            "<r>\n  <k/>\n  <c/></r>"
        );
        // An end tag after it closes the line before, rather than standing
        // indented as a child.
        assert_eq!(
            edited("<r>\n  <k/>\n  <a/> <b/></r>", "<r><k/></r>"),
            "<r>\n  <k/></r>"
        );
        assert_eq!(
            edited("<r>\r\n  <a/><b/>\r\n  <c/>\r\n</r>\r\n", "<r><b/></r>"),
            "<r>\r\n  <b/>\r\n</r>\r\n"
        );
    }

    #[test]
    fn same_line_siblings_removed_together_take_their_line() {
        assert_eq!(
            edited("<r>\n  <k/>\n  <a/> <b/>\n</r>", "<r><k/></r>"),
            "<r>\n  <k/>\n</r>"
        );
        assert_eq!(
            edited("<r>\n  <k/>\n  <b/></r>", "<r><k/></r>"),
            "<r>\n  <k/></r>"
        );
        assert_eq!(
            edited(
                "<r>\n  <x>1</x> <!--c--> <x>2</x>\n  <k/>\n</r>",
                "<r><k/></r>"
            ),
            "<r>\n  <!--c-->\n  <k/>\n</r>"
        );
    }

    #[test]
    fn a_repeated_original_is_paired_in_order() {
        assert_eq!(
            edited(
                "<r>\n  <x>1<!--1--></x>\n  <x>2</x>\n  <x>1<!--3--></x>\n</r>",
                "<r><x>2</x><x>1</x></r>"
            ),
            "<r>\n  <x>2</x>\n  <x>1<!--1--></x>\n</r>"
        );
    }

    #[test]
    fn a_group_holds_its_canonical_forms_only_until_it_recurses() {
        let nested = |leaf: &str| {
            format!(
                "<r>{}<v>{leaf}</v>{}</r>",
                "<e><p>x</p>".repeat(50),
                "</e>".repeat(50)
            )
        };
        forms_alive::take_most();
        assert_eq!(edited(&nested("1"), &nested("2")), nested("2"));
        // One group's forms at a time, not one level's for each level above.
        assert!(forms_alive::take_most() <= 4);
    }

    #[test]
    fn neighbours_removed_before_an_end_tag_on_the_last_ones_line_take_their_lines() {
        assert_eq!(
            edited("<r>\n  <k/>\n  <a/>\n  <b/></r>\n", "<r><k/></r>"),
            "<r>\n  <k/>\n</r>\n"
        );
        assert_eq!(
            edited("<r>\n  <k/>\n  <a/> <c/>\n  <b/></r>", "<r><k/></r>"),
            "<r>\n  <k/>\n</r>"
        );
    }

    #[test]
    fn a_removal_with_nothing_before_it_takes_the_spaces_after_it() {
        assert_eq!(edited("<r><a/> <b/></r>", "<r><b/></r>"), "<r><b/></r>");
        assert_eq!(edited("<r><b/> <a/></r>", "<r><b/></r>"), "<r><b/></r>");
        assert_eq!(
            edited("<r><a/>\t<c/> <b/></r>", "<r><b/></r>"),
            "<r><b/></r>"
        );
    }

    #[test]
    fn lines_end_where_the_documents_version_ends_them() {
        let nel =
            "<?xml version=\"1.1\"?>\u{85}<cfg>\u{85}  <a>3</a>\u{85}  <b>2</b>\u{85}</cfg>\u{85}";
        assert_eq!(
            edited(nel, "<cfg><a>3</a><c>4</c></cfg>"),
            "<?xml version=\"1.1\"?>\u{85}<cfg>\u{85}  <a>3</a>\u{85}  <c>4</c>\u{85}</cfg>\u{85}"
        );
        assert_eq!(
            edited("<r>\r  <a>1</a>\r</r>\r", "<r><a>1</a><b>2</b></r>"),
            "<r>\r  <a>1</a>\r  <b>2</b>\r</r>\r"
        );
    }

    #[test]
    fn a_line_removed_whole_takes_its_trailing_spaces() {
        assert_eq!(
            edited("<r>\n  <a/>\n  <b/>  \n</r>", "<r><a/></r>"),
            "<r>\n  <a/>\n</r>"
        );
    }

    #[test]
    fn a_result_with_two_roots_is_refused() {
        let two_roots = Node::Map(
            [
                ("r".to_owned(), Node::Leaf(XmlLeaf(String::new()))),
                ("s".to_owned(), Node::Leaf(XmlLeaf(String::new()))),
            ]
            .into_iter()
            .collect(),
        );
        assert!(apply("<r/>", &read("<r/>"), &two_roots, &Pairing::default()).is_err());
    }

    #[test]
    fn a_result_with_another_root_is_refused_by_name() {
        let refusal = apply("<r/>", &read("<r/>"), &read("<s/>"), &Pairing::default()).unwrap_err();
        assert!(
            refusal
                .to_string()
                .contains("the result's root element is not TARGET's"),
            "{refusal}"
        );
    }

    #[test]
    fn a_refusal_indexes_only_a_repeated_element() {
        let target = "<r><p a='1'>t</p><q a='1'>t</q><q a='2'/></r>";
        let mixed = |at: &[&str]| {
            let mut result = read(target);
            let mut node = &mut result;
            for &step in at {
                node = match node {
                    Node::Map(map) => &mut map[step],
                    Node::Array(elements) => &mut elements[step.parse::<usize>().unwrap()],
                    Node::Leaf(_) => unreachable!(),
                };
            }
            node.as_map_mut()
                .unwrap()
                .insert("c".to_owned(), Node::Leaf(XmlLeaf(String::new())));
            apply(target, &read(target), &result, &Pairing::default())
                .unwrap_err()
                .to_string()
        };
        let lone = mixed(&["r", "p"]);
        assert!(lone.contains("`r/p`"), "{lone}");
        let repeated = mixed(&["r", "q", "0"]);
        assert!(repeated.contains("`r/q[0]`"), "{repeated}");
    }

    #[test]
    fn a_new_name_goes_after_the_last_child_that_stays() {
        assert_eq!(
            edited("<r>\n  <a/>\n  <b/>\n</r>", "<r><a/><c/></r>"),
            "<r>\n  <a/>\n  <c/>\n</r>"
        );
        assert_eq!(
            edited(
                "<channel name=\"x\">\n  <property name=\"a\"/>\n</channel>",
                "<channel name=\"x\"><other/></channel>"
            ),
            "<channel name=\"x\">\n  <other/>\n</channel>"
        );
        assert_eq!(edited("<r><a/></r>", "<r><b/></r>"), "<r><b/></r>");
    }

    #[test]
    fn a_record_pruned_while_another_is_added_leaves_the_rest_untouched() {
        let target = "<s>\n  <x id=\"a\">1</x>\n  <!-- b -->\n  <x id=\"b\"><!-- in -->2</x>\n  \
                      <x id=\"c\"><![CDATA[<z>]]></x>\n</s>";
        assert_eq!(
            edited(
                target,
                "<s><x id=\"b\">2</x><x id=\"c\">&lt;z&gt;</x><x id=\"d\">4</x></s>"
            ),
            "<s>\n  <!-- b -->\n  <x id=\"b\"><!-- in -->2</x>\n  \
             <x id=\"c\"><![CDATA[<z>]]></x>\n  <x id=\"d\">4</x>\n</s>"
        );
    }

    #[test]
    fn an_element_holding_only_a_comment_keeps_it_when_an_attribute_changes() {
        assert_eq!(
            edited(
                "<r>\n  <p a=\"1\">\n    <!-- keep this note -->\n  </p>\n</r>\n",
                "<r><p a=\"2\"/></r>"
            ),
            "<r>\n  <p a=\"2\">\n    <!-- keep this note -->\n  </p>\n</r>\n"
        );
        assert_eq!(
            edited("<r>\n  <p a=\"1\">t</p>\n</r>\n", "<r><p a=\"1\"/></r>"),
            "<r>\n  <p a=\"1\"/>\n</r>\n"
        );
    }

    // ----- scaling -----

    // Each size is large enough that a step quadratic in it outlasts
    // [`within_a_minute`] in a debug build, and otherwise as small as it can be.

    fn edit_scales(target: String, result: &str) -> String {
        let (read_target, result) = (read(&target), read(result));
        within_a_minute(move || apply(&target, &read_target, &result, &Pairing::default())).unwrap()
    }

    #[test]
    fn an_element_with_many_differently_named_children_scales() {
        let children: String = (0..150_000).map(|i| format!("<e{i}/>")).collect();
        let result = format!("<r>{children}<new/></r>");
        assert_eq!(edit_scales(format!("<r>{children}</r>"), &result), result);
    }

    #[test]
    fn adding_many_elements_of_one_name_scales() {
        let new: String = (0..120_000).map(|i| format!("<e>{i}</e>")).collect();
        for kept in ["<e>a</e>", ""] {
            let result = format!("<r>{kept}{new}</r>");
            assert_eq!(edit_scales("<r><e>a</e></r>".to_owned(), &result), result);
        }
    }

    #[test]
    fn a_comment_in_an_element_outlives_a_change_to_what_it_holds() {
        let users =
            "<u>\n    <!-- how to -->\n    <!--\n    <user/>\n    -->\n    <?pi x?>\n</u>\n";
        let with_role = users.replace("</u>", "    <role n=\"a\"/>\n    <role n=\"b\"/>\n</u>");
        assert_eq!(
            edited(users, "<u><role n=\"a\"/><role n=\"b\"/></u>"),
            with_role
        );
        assert_eq!(edited(&with_role, "<u/>"), users);
        for (target, result, expected) in [
            (
                "<r><!--c--></r>\n",
                "<r><a/></r>",
                "<r><!--c-->\n  <a/>\n</r>\n",
            ),
            ("<r><!--c--><a/> </r>", "<r/>", "<r><!--c--></r>"),
            (
                "<r>\n  <p>1<!--c--><?d?></p>\n</r>",
                "<r><p><a/></p></r>",
                "<r>\n  <p>\n    <!--c-->\n    <?d?>\n    <a/>\n  </p>\n</r>",
            ),
            (
                "<r>\n  <!--c-->\n  <a/>\n</r>",
                "<r>1</r>",
                "<r><!--c-->1</r>",
            ),
            ("<r>1<!--c--></r>", "<r/>", "<r><!--c--></r>"),
            ("<r>\n  1\n  <!--c-->\n</r>", "<r/>", "<r><!--c--></r>"),
            ("<r>1<!--c--></r>", "<r>2</r>", "<r>2<!--c--></r>"),
            ("<r><!--c-->1</r>", "<r>2</r>", "<r><!--c-->2</r>"),
            (
                "<r>\n  <!--c-->\n  1\n  <?d?>\n</r>",
                "<r>&lt;2</r>",
                "<r>\n  <!--c-->\n  &lt;2\n  <?d?>\n</r>",
            ),
            (
                "<r>1<!--c-->1<!--d--></r>",
                "<r>2</r>",
                "<r>2<!--c--><!--d--></r>",
            ),
            (
                "<r><!--c-->1<!--d-->1</r>",
                "<r>2</r>",
                "<r><!--c--><!--d-->2</r>",
            ),
            ("<r><!--c--></r>", "<r>2</r>", "<r><!--c-->2</r>"),
            (
                "<r>\r\n\t<!--é-->\r\n\tü<![CDATA[😀]]> \r\n</r>",
                "<r>ß</r>",
                "<r>\r\n\t<!--é-->\r\n\tß \r\n</r>",
            ),
            // One-line whitespace is text before a comment's own text, never after it.
            ("<r><!--c-->1</r>", "<r> 2</r>", "<r> 2<!--c--></r>"),
            ("<r><!--c--> 1</r>", "<r>2</r>", "<r><!--c-->2</r>"),
            ("<r>1<!--c--></r>", "<r>2  </r>", "<r>2 &#x20;<!--c--></r>"),
            ("<r>1<!--c--></r>", "<r> </r>", "<r>&#x20;<!--c--></r>"),
        ] {
            let written = edited(target, result);
            assert_eq!(written, expected, "{target} to {result}");
            assert_eq!(read(&written), read(result), "{written}");
        }
    }

    #[test]
    fn a_changed_element_keeps_its_own_comments_when_others_come_or_go() {
        let server = |id: &str, comment: &str, port: usize| {
            format!("  <s id='{id}'>\n    <!--{comment}-->\n    <p>{port}</p>\n  </s>\n")
        };
        let list = |servers: &[String]| format!("<r>\n{}</r>\n", servers.concat());
        let (a, b, c) = (
            server("a", "A", 1),
            server("b", "B", 2),
            server("c", "C", 1),
        );
        let new = "  <s id='n'>\n    <p>9</p>\n  </s>\n".to_owned();
        let all = list(&[a.clone(), b.clone(), c.clone()]);
        for expected in [
            [server("b", "B", 3), c.clone()].as_slice(),
            &[new.clone(), server("a", "A", 7), b.clone(), c.clone()],
            &[a.clone(), new.clone(), server("c", "C", 7)],
            // Every value but the id is another's too.
            &[server("b", "B", 1), server("c", "C", 2)],
            &[server("c", "C", 2), a.clone(), server("b", "B", 1)],
        ] {
            let expected = list(expected);
            assert_eq!(edited(&all, &expected), expected);
        }
        let text = |id: &str, text: &str| format!("<u n='{id}'>{text}<!--about {id}--></u>");
        assert_eq!(
            edited(
                &format!("<r>{}{}</r>", text("a", "x"), text("b", "y")),
                "<r><u n='b'>z</u></r>"
            ),
            format!("<r>{}</r>", text("b", "z"))
        );
    }

    #[test]
    fn a_changed_element_is_told_by_its_merge_key_alone() {
        // Of two values that change places, one is an element's name.
        let text =
            "<r>\n  <s image='x' n='a'><!--A--></s>\n  <s image='y' n='b'><!--B--></s>\n</r>\n";
        let swapped =
            "<r>\n  <s image='y' n='a'><!--A--></s>\n  <s image='x' n='b'><!--B--></s>\n</r>\n";
        assert_eq!(edited(text, swapped), swapped);
        let one = swapped.replace("  <s image='x' n='b'><!--B--></s>\n", "");
        assert_eq!(edited_by(&["r/s=@n"], text, &one), one);
        // Without a key, or with one two of the result's share, nothing says which.
        let anew = "<r>\n  <s image='y' n='a'/>\n  <s image='x' n='b'/>\n</r>\n";
        assert_eq!(edited_by(&[], text, swapped), anew);
        assert_eq!(edited_by(&["r/t=@n"], text, swapped), anew);
        assert_eq!(
            edited(
                "<r><s n='a'>1<!--x--></s><s n='a'>2<!--y--></s><t>1<!--z--></t></r>",
                "<r><s n='a'>1</s><s n='a'>3</s><t>2</t></r>"
            ),
            "<r><s n='a'>1<!--x--></s><s n='a'>3</s><t>2<!--z--></t></r>"
        );
        // The merge makes one element under a key of the first TARGET holds.
        let twice = "<r><s n='a'>1<!--x--></s><s n='a'>2<!--y--></s></r>";
        for text in ["2", "3"] {
            assert_eq!(
                edited(twice, &format!("<r><s n='a'>{text}</s></r>")),
                format!("<r><s n='a'>{text}<!--x--></s></r>")
            );
        }
        // Repeats stay in order, each with its own.
        let repeats = "<r><e>1<!--x--></e><e>2<!--y--></e><e>1<!--z--></e></r>";
        for (from, to) in [
            ("<e>2<!--y--></e>", "<e>3</e>"),
            ("<e>2<!--y--></e>", ""),
            ("<e>1<!--z--></e>", ""),
        ] {
            let changed = repeats.replace(from, to);
            assert_eq!(edited(repeats, &changed), changed);
        }
        // A path in a record starts at the record.
        let nested = "<r><s n='a'><t><u k='1'>1<!--x--></u></t></s></r>";
        let changed = nested.replace(">1<", ">2<");
        assert_eq!(edited_by(&["@n,@k"], nested, &changed), changed);
    }

    #[test]
    fn elements_in_another_order_keep_their_own_text() {
        assert_eq!(
            edited(
                "<r>\n  <a id='1'><!--1--></a>\n  <!--between-->\n  \
                 <a  id='2'>\n    <v>2</v> <!--2-->\n  </a>\n  <a id='3'/>\n</r>\n",
                "<r><a id='2'><v>2</v></a><a id='4'/><a id='1'/><a id='3'/></r>"
            ),
            "<r>\n  <a  id='2'>\n    <v>2</v> <!--2-->\n  </a>\n  <a id='4'/>\n  \
             <a id='1'><!--1--></a>\n  <a id='3'/>\n  <!--between-->\n</r>\n"
        );
        // A new one ahead of the one that stays is not the one removed after it.
        assert_eq!(
            edited("<r><a>1</a><a>2<!--2--></a></r>", "<r><a>9</a><a>1</a></r>"),
            "<r><a>9</a><a>1</a></r>"
        );
        // The new one is between the two that change places.
        assert_eq!(
            edited(
                "<r><a>1<!--1--></a><a>2<!--2--></a><a>3<!--3--></a><a>4</a></r>",
                "<r><a>1</a><a>9</a><a>4</a><a>3</a></r>"
            ),
            "<r><a>1<!--1--></a><a>9</a><a>4</a><a>3<!--3--></a></r>"
        );
    }

    #[test]
    fn a_comment_closing_an_elements_line_stays_with_it() {
        let target = "<r>\n  <a>1</a> <!-- one -->\n  <b>2</b> <!-- about b -->\n</r>";
        assert_eq!(
            edited(target, "<r><a>1</a><a>2</a></r>"),
            "<r>\n  <a>1</a> <!-- one -->\n  <a>2</a>\n  <!-- about b -->\n</r>"
        );
    }

    #[test]
    fn what_follows_a_comment_closing_an_elements_line_stays_after_it() {
        assert_eq!(
            edited(
                "<r>\n  <a>1</a> <!-- one -->  \n</r>",
                "<r><a>1</a><a>2</a></r>"
            ),
            "<r>\n  <a>1</a> <!-- one -->\n  <a>2</a>  \n</r>"
        );
    }

    #[test]
    fn an_end_tag_on_its_own_line_takes_new_children_above_it() {
        assert_eq!(
            edited("<r>\n  <p><a/>\n  </p>\n</r>", "<r><p><b/></p></r>"),
            "<r>\n  <p>\n    <b/>\n  </p>\n</r>"
        );
    }

    #[test]
    fn a_parent_written_on_one_line_keeps_its_children_there() {
        assert_eq!(
            edited("<r>\n  <p><a/></p>\n</r>", "<r><p><a/><b/></p></r>"),
            "<r>\n  <p><a/><b/></p>\n</r>"
        );
    }

    #[test]
    fn a_root_alone_on_its_line_takes_children_on_lines_of_their_own() {
        assert_eq!(
            edited(
                "<Preferences a=\"1\"/>",
                "<Preferences a=\"1\"><x/></Preferences>"
            ),
            "<Preferences a=\"1\">\n  <x/>\n</Preferences>"
        );
    }
}
