//! Run diagnostics: the things config-graft did to a value, or to TARGET's mode,
//! that the caller did not ask for and could not see from the output alone.
//!
//! A [`Warning`] is produced wherever data changes shape without being a managed
//! edit, or a pass has to start over, and every one of them prints through
//! [`emit`], so there is a single place that decides how a diagnostic looks.
//!
//! Warnings are diagnostics only -- they never change the exit code.

use std::fmt;
use std::path::PathBuf;

use crate::format::FormatKind;
use crate::mode::{special_bit_names, ModeCause, ModeChange};
use crate::render::{render_fields, render_key, render_selector, show_path, write_separated};
use crate::value::{Leaf, Node};

/// One step of a [`DiagnosticPath`].
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Step {
    /// An object key.
    Key(String),
    /// A position in an array, rendered `[n]`: the element of an input that a
    /// warning about one value is about.
    Index(usize),
    /// The record of a keyed array, rendered `[field=value]`; `field` is the key
    /// field's path from the record, and `value` the key value's `--diff` token, so
    /// a string is already quoted.
    Selector { field: Vec<String>, value: String },
}

/// Where a diagnostic points. The engine's [`crate::reconcile::ManagedPath`] stops
/// at an array because management does; this one can also step into one, to an
/// element by position or to a keyed record by its key, to name what a warning is
/// about there. Only ever rendered and compared, never used to manage anything.
#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct DiagnosticPath(Vec<Step>);

impl DiagnosticPath {
    /// An empty path (the document root).
    pub(crate) fn new() -> DiagnosticPath {
        DiagnosticPath(Vec::new())
    }

    /// Append a step, descending one level.
    pub(crate) fn push(&mut self, step: Step) {
        self.0.push(step);
    }

    /// Drop the last step.
    pub(crate) fn pop(&mut self) {
        self.0.pop();
    }

    /// Prepend a step -- used as a warning bubbles up out of a subtree, gaining its
    /// parent key (or its record's selector) at each level.
    pub(crate) fn prepend(&mut self, step: Step) {
        self.0.insert(0, step);
    }
}

impl FromIterator<Step> for DiagnosticPath {
    fn from_iter<I: IntoIterator<Item = Step>>(steps: I) -> DiagnosticPath {
        DiagnosticPath(steps.into_iter().collect())
    }
}

impl std::ops::Deref for DiagnosticPath {
    type Target = [Step];
    fn deref(&self) -> &[Step] {
        &self.0
    }
}

/// Which of a run's inputs a warning is about.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    Target,
    Desired,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::Target => "TARGET",
            Source::Desired => "DESIRED",
        }
    }
}

/// Something a run changed about a value beyond applying the managed edits.
pub struct Warning<L: Leaf> {
    /// Where the warning points.
    pub path: DiagnosticPath,
    pub kind: WarningKind<L>,
}

/// How many warnings that can come once per value are named before the rest are
/// [`WarningKind::MoreAlike`]: each names a whole key path, so naming every one
/// would bury the others and could outgrow the file many times over.
pub(crate) const NAMED: usize = 5;

/// What a [`Warning`] reports.
pub enum WarningKind<L: Leaf> {
    /// An array where TARGET's and DESIRED's reorders admit no single order. The
    /// order is still resolved deterministically; `elements` are the ones it placed
    /// against an order one side asked for.
    ContradictoryReorder { elements: Vec<Element<L>> },
    /// One input array held the same identity more often than the result does,
    /// without the other side having removed any: both changed the array since BASE,
    /// so the merge kept one copy, or none where the value was also pruned, or
    /// DESIRED holds a single record under a merge key TARGET repeats.
    DuplicateCollapsed {
        source: Source,
        /// What repeated: the element itself, or the key field's value under a
        /// merge key.
        matched: Node<L>,
        /// Where `source` first holds it.
        index: usize,
        /// The merge-key field `matched` is the value of, as a path from the
        /// record, or `None` when the array is matched by whole value.
        key: Option<Vec<String>>,
        /// How many times it appeared in that input, and how many survived.
        held: usize,
        kept: usize,
        /// Whether it is a key DESIRED holds once.
        declared_once: bool,
    },
    /// An array where DESIRED holds several records under one merge key, and added one
    /// while one the app wrote something in matches none of DESIRED's: the two may be one
    /// record. `key` is the key's value and `field` its path from the record.
    UnmatchedRecords { key: Node<L>, field: Vec<String> },
    /// The `UnmatchedRecords` past the first few, counted.
    MoreUnmatchedRecords { more: usize },
    /// The `DuplicateCollapsed`s for `source` past the first few, counted.
    MoreDuplicatesCollapsed { source: Source, more: usize },
    /// The tail of a run of `ValueNormalized`s, summarised rather than printed one
    /// by one -- a `defaults export` domain stores every date as an `f64`, so
    /// listing each would bury every other diagnostic.
    MoreValuesNormalized {
        source: Source,
        more: usize,
        because: &'static str,
    },
    /// A value the run's output encoding cannot hold exactly, replaced as soon as it was
    /// read with one that it can -- so the reconcile, `--diff` and the write all
    /// agree. `because` completes the sentence `... because <because>`.
    ValueNormalized {
        source: Source,
        because: &'static str,
    },
    /// A byte the output encoding cannot carry, kept because the file already had
    /// it -- so the result loads on macOS but in no conforming parser.
    NonConformingByteKept {
        character: char,
        because: &'static str,
    },
    /// The warnings past the first [`NAMED`] of one kind, counted rather than named:
    /// `what` says of them what the named ones said of theirs.
    MoreAlike { more: usize, what: &'static str },
    /// Normalization made array elements (or, under a merge key, their keys) equal
    /// that an input distinguished, and the merge kept fewer of them.
    ArrayCollapsed {
        /// The merge-key field and its value (a `--diff` token) the collapsed
        /// records now share, when the array matches its records by merge key;
        /// `None` when it matches by value.
        key: Option<(Vec<String>, String)>,
        distinct: usize,
        kept: usize,
        because: &'static str,
    },
    /// The `ArrayCollapsed`s past the first few, counted.
    MoreArraysCollapsed { more: usize },
    /// A scoped `--merge-key` whose path named no array in any input, so it applied
    /// to nothing. `scope` is the `PATH` as the user wrote it.
    UnusedMergeKeyScope { scope: String },
    /// An array a scoped `--merge-key` names, none of whose elements carries any of
    /// its `fields`, each a path from the record, so the merge matches them by whole
    /// value. `scope` is the `PATH` as the user wrote it.
    UncarriedMergeKey {
        scope: String,
        fields: Vec<Vec<String>>,
    },
    /// The arrays past the first few `UncarriedMergeKey` names for one scope, counted
    /// rather than named: `scope` and `fields` are as there.
    MoreUncarriedMergeKey {
        scope: String,
        fields: Vec<Vec<String>>,
        more: usize,
    },
    /// An XML scoped `--merge-key` whose path holds an element carrying none of
    /// its `fields`, each a path from the record, so the merge does not key it.
    /// `scope` is the `PATH` as the user wrote it.
    UnkeyedScope {
        scope: String,
        fields: Vec<Vec<String>>,
    },
    /// An XML `--list` path that named no element below the root element in any
    /// input, so it applied to nothing. `path` is its names joined by `/`;
    /// `names_root` says it named the root element itself, which is never a list.
    UnusedList { path: String, names_root: bool },
    /// A `--keep` path, its keys as `kept`, that runs into the array the warning
    /// points at. An array's elements have no keys for a path to go on by, so the
    /// prune left the whole array alone, where it would otherwise have taken
    /// something from it.
    KeptPathStopped { kept: Vec<String> },
    /// TARGET's XML element was `xsi:nil`, and DESIRED gives it content without
    /// saying it is nil, so the nil is removed.
    XmlNilCleared,
    /// DESIRED makes an XML element `xsi:nil`, so the content TARGET gave it is
    /// removed: its child elements, by name, or its text when `children` is empty.
    XmlNilDropsContent { children: Vec<String> },
    /// An XML element keeps TARGET's `xsi:nil` or text beside what DESIRED gives
    /// it, because `--no-prune` removes neither.
    XmlNilKept,
    /// A rewrite of `file` kept its permission bits but not every special bit, as
    /// `change` says. About the file rather than a key, so its warning's `path` is
    /// always the document root.
    SpecialModeBitsCleared { file: PathBuf, change: ModeChange },
    /// TARGET no longer held the bytes pass `pass` of `passes` reconciled when the
    /// write came to replace it, so that pass wrote nothing. About the file rather
    /// than a key, so its warning's `path` is always the document root.
    TargetChanged {
        file: PathBuf,
        pass: usize,
        passes: usize,
    },
    /// TARGET was empty or missing at pass `pass` of `passes` after an earlier pass
    /// read content from it, as an app partway through a save leaves it, so that
    /// pass wrote nothing rather than reconcile it as a first apply. Its warning's
    /// `path` is always the document root.
    TargetEmptied {
        file: PathBuf,
        pass: usize,
        passes: usize,
    },
    /// BASE was given and is there, but could not be read as this format's
    /// mapping, so the run went on without it and pruned nothing. `reason` says
    /// what was wrong with it. Its warning's `path` is always the document root.
    BaseUnusable { reason: String },
}

/// An element of an array, as a warning names it.
pub enum Element<L: Leaf> {
    /// A record by its merge key: the key field's path from the record, and its value.
    Keyed { field: Vec<String>, value: Node<L> },
    /// An element matched by whole value, which is at `index` in `source`.
    At {
        source: Source,
        index: usize,
        value: Node<L>,
    },
}

/// The element `value` of the array at `array` as a warning shows it: a plain value of a
/// list that is not part of a record, itself. Any other is named by its [`place`].
fn shown<L: Leaf>(array: &DiagnosticPath, value: &Node<L>) -> Option<String> {
    let in_record = array.iter().any(|step| !matches!(step, Step::Key(_)));
    (!in_record && matches!(value, Node::Leaf(_))).then(|| value.to_string())
}

/// Where the element at `index` of the array at `array` is, as a path.
fn place(array: &DiagnosticPath, index: usize, sep: &str) -> String {
    let mut place = array.clone();
    place.push(Step::Index(index));
    format!("`{}`", place.render(sep))
}

impl<L: Leaf> Warning<L> {
    /// The message body, without the `config-graft: warning: ` prefix. `sep` is
    /// the format's key-path separator (`.`, `:` for plist, `/` for XML and for a
    /// tree).
    pub fn render(&self, sep: &str) -> String {
        let at = self.path.render(sep);
        match &self.kind {
            WarningKind::ContradictoryReorder { elements } => {
                let name = |element: &Element<L>| match element {
                    Element::Keyed { field, value } => render_key(field, value, sep),
                    Element::At {
                        source,
                        index,
                        value,
                    } => shown(&self.path, value).unwrap_or_else(|| {
                        format!("{} in {}", place(&self.path, *index, sep), source.label())
                    }),
                };
                let elements = fmt::from_fn(|f| write_separated(f, elements, ", ", name));
                format!(
                    "array `{at}` had a contradictory reorder of [{elements}] between \
                     TARGET and DESIRED; resolved deterministically (TARGET order \
                     preferred)"
                )
            }
            WarningKind::DuplicateCollapsed {
                source,
                matched,
                index,
                key,
                held,
                kept,
                declared_once,
            } => format!(
                "array `{at}` in {} holds {} {held} times; {}",
                source.label(),
                match key {
                    Some(field) => render_selector(field, matched, sep),
                    None =>
                        shown(&self.path, matched).unwrap_or_else(|| place(&self.path, *index, sep)),
                },
                if *declared_once {
                    "DESIRED holds one record under that key, so the merge keeps the first \
                     and drops the rest"
                        .to_string()
                } else {
                    let kept = match kept {
                        0 => "none".to_string(),
                        1 => "one".to_string(),
                        n => n.to_string(),
                    };
                    format!(
                        "TARGET and DESIRED both differ from BASE here, so the merge keeps \
                         {kept} of them"
                    )
                }
            ),
            WarningKind::UnmatchedRecords { key, field } => format!(
                "array `{at}` holds a record {} that matches none of the several DESIRED \
                 holds under that key, so it is kept, and DESIRED's is added beside it; \
                 remove one if they are the same record",
                render_selector(field, key, sep)
            ),
            WarningKind::MoreUnmatchedRecords { more } => {
                format!("records under {more} further keys were kept and added in the same way")
            }
            WarningKind::MoreDuplicatesCollapsed { source, more } => format!(
                "{more} further elements {} repeats lose copies in the same way",
                source.label()
            ),
            WarningKind::MoreArraysCollapsed { more } => format!(
                "normalizing made {more} further groups of values or keys identical, and \
                 the merge kept fewer of them in the same way"
            ),
            WarningKind::NonConformingByteKept { character, because } => format!(
                "`{at}` holds U+{:04X}, which XML 1.0 cannot represent; the file \
                 already holds it, so it is kept as it is, and an XML plist holding \
                 it will not load in a conforming parser -- {because}",
                *character as u32
            ),
            WarningKind::MoreAlike { more, what } => format!("{more} further {what}"),
            WarningKind::ArrayCollapsed {
                key: None,
                distinct,
                kept,
                because,
            } => format!(
                "array `{at}` held {distinct} values that normalizing made \
                 identical, and the merge kept only {kept} of them; {because}"
            ),
            WarningKind::ArrayCollapsed {
                key: Some((field, value)),
                distinct,
                kept,
                because,
            } => format!(
                "array `{at}` held {distinct} keys that normalizing made {}, and \
                 records sharing a key are merged, so only {kept} survived; \
                 {because}",
                render_selector(field, value, sep)
            ),
            WarningKind::UnusedMergeKeyScope { scope } => format!(
                "--merge-key scope `{}` names no array in TARGET, DESIRED or BASE, so \
                 it applies to nothing; {}inside a keyed record a scope starts at the \
                 record",
                as_typed(scope),
                if sep == FormatKind::Xml.path_sep() {
                    String::new()
                } else {
                    format!(
                        "a key that holds `{sep}` is written in double quotes \
                         (`x{sep}\"a{sep}b\"`), and "
                    )
                }
            ),
            WarningKind::UncarriedMergeKey { scope, fields } => format!(
                "--merge-key scope `{}`: no element of the array `{at}` in TARGET or \
                 DESIRED carries `{}`, so they are matched by whole value",
                as_typed(scope),
                render_fields(fields, sep)
            ),
            WarningKind::MoreUncarriedMergeKey {
                scope,
                fields,
                more,
            } => format!(
                "--merge-key scope `{}`: no element of {more} further array{} it names \
                 carries `{}` either",
                as_typed(scope),
                if *more == 1 { "" } else { "s" },
                render_fields(fields, sep)
            ),
            WarningKind::UnkeyedScope { scope, fields } => format!(
                "--merge-key scope `{}`: an element there carries none of `{}`, so it is \
                 not keyed and merges field by field; --list makes it a list",
                as_typed(scope),
                render_fields(fields, sep)
            ),
            WarningKind::UnusedList {
                path,
                names_root: true,
            } => format!(
                "--list `{}` names the root element, which is never a list, so it applies \
                 to nothing; a path below it starts with its name",
                path.escape_debug()
            ),
            WarningKind::UnusedList {
                path,
                names_root: false,
            } => format!(
                "--list `{}` names no element below the root element in TARGET, DESIRED \
                 or BASE, so it applies to nothing; a path starts with the root element's \
                 name",
                path.escape_debug()
            ),
            WarningKind::KeptPathStopped { kept } => format!(
                "--keep `{}` runs into the array `{at}`, whose elements a PATH cannot \
                 name, so nothing in that array is pruned",
                kept.iter()
                    .cloned()
                    .map(Step::Key)
                    .collect::<DiagnosticPath>()
                    .render(sep)
            ),
            WarningKind::XmlNilCleared => format!(
                "`{at}` was xsi:nil in TARGET, and DESIRED gives it content, which a nil \
                 element cannot hold, so its xsi:nil is removed"
            ),
            WarningKind::XmlNilDropsContent { children } => format!(
                "DESIRED makes `{at}` xsi:nil, which holds no content, so the content TARGET \
                 gave it is removed: {}",
                if children.is_empty() {
                    "its text".to_owned()
                } else {
                    let names: Vec<String> = children
                        .iter()
                        .map(|name| format!("`{}`", name.escape_debug()))
                        .collect();
                    format!("its child elements {}", names.join(", "))
                }
            ),
            WarningKind::XmlNilKept => format!(
                "`{at}` holds both xsi:nil and content, which a nil element cannot: DESIRED \
                 gives one, and --no-prune keeps TARGET's other"
            ),
            WarningKind::SpecialModeBitsCleared { file, change } => {
                let ModeChange {
                    from,
                    to,
                    ruled_out,
                    cause,
                    refused,
                } = change;
                let mut parts = Vec::new();
                if *ruled_out != 0 {
                    let why = match cause {
                        ModeCause::NewOwner { from, to } => {
                            format!(" because it would now be owned by {to} instead of {from}")
                        }
                        ModeCause::InPlaceWrite => {
                            ", as an in-place write by this user would on this platform".to_string()
                        }
                    };
                    parts.push(format!("{}{why}", special_bit_names(*ruled_out)));
                }
                if *refused != 0 {
                    let them = if refused.count_ones() > 1 {
                        "them"
                    } else {
                        "it"
                    };
                    parts.push(format!(
                        "{} because this system would not keep {them}",
                        special_bit_names(*refused)
                    ));
                }
                format!(
                    "`{}` had mode 0{from:03o}; the rewrite cleared {}, so it is now 0{to:03o}",
                    show_path(file),
                    parts.join(", and ")
                )
            }
            WarningKind::TargetChanged { file, pass, passes } => format!(
                "{} changed between config-graft's read and its write, so pass {pass} \
                 of {passes} wrote nothing",
                show_path(file)
            ),
            WarningKind::TargetEmptied { file, pass, passes } => format!(
                "{} is empty or missing after an earlier pass read content from it, as \
                 an app partway through saving it would leave it, so pass {pass} of \
                 {passes} wrote nothing",
                show_path(file)
            ),
            WarningKind::BaseUnusable { reason } => format!(
                "BASE cannot be used, so this run reconciles without it and prunes \
                 nothing: {reason}"
            ),
            WarningKind::MoreValuesNormalized {
                source,
                more,
                because,
            } => format!(
                "{more} further values in {} were read the same way, because \
                 {because}",
                source.label()
            ),
            WarningKind::ValueNormalized { source, because } => format!(
                "`{at}` in {} was read less exactly than it is stored, because {because}",
                source.label()
            ),
        }
    }
}

/// `text` from the command line as the user typed it: a quote or backslash
/// shows as is, and anything else `escape_debug` escapes, which cannot reach
/// the terminal raw, escaped.
fn as_typed(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '"' | '\'' | '\\' => c.to_string(),
            _ => c.escape_debug().to_string(),
        })
        .collect()
}

/// Drops from `warnings` each one another there says better: a scope reported
/// as naming elements the format cannot key names something, so saying it
/// names nothing would send the user hunting for a typo.
pub(crate) fn drop_superseded<L: Leaf>(warnings: &mut Vec<Warning<L>>) {
    let unkeyed: Vec<String> = warnings
        .iter()
        .filter_map(|warning| match &warning.kind {
            WarningKind::UnkeyedScope { scope, .. } => Some(scope.clone()),
            _ => None,
        })
        .collect();
    warnings.retain(|warning| {
        !matches!(
            &warning.kind,
            WarningKind::UnusedMergeKeyScope { scope } if unkeyed.contains(scope)
        )
    });
}

/// Print run diagnostics to stderr. The one place a warning becomes text, so
/// every source of them looks the same to a reader.
///
/// Printed in one piece, since stderr is unbuffered, and before returning, so
/// each warning still reaches stderr before anything the run writes after it. A
/// stderr nobody reads (a closed pipe) loses the warnings, never the run.
pub(crate) fn emit<L: Leaf>(warnings: &[Warning<L>], sep: &str) {
    use std::fmt::Write as _;
    use std::io::Write as _;
    let mut text = String::new();
    for w in warnings {
        writeln!(text, "config-graft: warning: {}", w.render(sep)).expect("writing to a String");
    }
    let _ = std::io::stderr().write_all(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::json::JsonLeaf;
    use crate::mode::Owner;

    fn rendered(change: ModeChange) -> String {
        Warning::<JsonLeaf> {
            path: DiagnosticPath::new(),
            kind: WarningKind::SpecialModeBitsCleared {
                file: PathBuf::from("/x/config.json"),
                change,
            },
        }
        .render(".")
    }

    #[test]
    fn a_mode_change_says_what_it_dropped_and_why() {
        let alice = Owner { uid: 501, gid: 20 };
        let root = Owner { uid: 0, gid: 0 };
        assert_eq!(
            rendered(ModeChange {
                from: 0o6755,
                to: 0o755,
                ruled_out: 0o6000,
                cause: ModeCause::NewOwner {
                    from: root,
                    to: alice
                },
                refused: 0,
            }),
            "`/x/config.json` had mode 06755; the rewrite cleared setuid and setgid \
             because it would now be owned by 501:20 instead of 0:0, so it is now 0755"
        );
        assert_eq!(
            rendered(ModeChange {
                from: 0o4640,
                to: 0o640,
                ruled_out: 0o4000,
                cause: ModeCause::InPlaceWrite,
                refused: 0,
            }),
            "`/x/config.json` had mode 04640; the rewrite cleared setuid, as an in-place \
             write by this user would on this platform, so it is now 0640"
        );
        assert_eq!(
            rendered(ModeChange {
                from: 0o5755,
                to: 0o755,
                ruled_out: 0o4000,
                cause: ModeCause::InPlaceWrite,
                refused: 0o1000,
            }),
            "`/x/config.json` had mode 05755; the rewrite cleared setuid, as an in-place \
             write by this user would on this platform, and sticky because this system \
             would not keep it, so it is now 0755"
        );
        assert_eq!(
            rendered(ModeChange {
                from: 0o2740,
                to: 0o740,
                ruled_out: 0,
                cause: ModeCause::InPlaceWrite,
                refused: 0o2000,
            }),
            "`/x/config.json` had mode 02740; the rewrite cleared setgid because this \
             system would not keep it, so it is now 0740"
        );
        assert_eq!(
            rendered(ModeChange {
                from: 0o6755,
                to: 0o755,
                ruled_out: 0,
                cause: ModeCause::InPlaceWrite,
                refused: 0o6000,
            }),
            "`/x/config.json` had mode 06755; the rewrite cleared setuid and setgid \
             because this system would not keep them, so it is now 0755"
        );
    }

    #[test]
    fn a_pass_that_found_target_changed_says_which_pass_wrote_nothing() {
        let warning = Warning::<JsonLeaf> {
            path: DiagnosticPath::new(),
            kind: WarningKind::TargetChanged {
                file: PathBuf::from("/x/config.json"),
                pass: 1,
                passes: 3,
            },
        };
        assert_eq!(
            warning.render("."),
            "/x/config.json changed between config-graft's read and its write, so pass 1 \
             of 3 wrote nothing"
        );
    }

    #[test]
    fn a_pass_that_found_target_emptied_says_why_it_wrote_nothing() {
        let warning = Warning::<JsonLeaf> {
            path: DiagnosticPath::new(),
            kind: WarningKind::TargetEmptied {
                file: PathBuf::from("/x/config.json"),
                pass: 2,
                passes: 3,
            },
        };
        assert_eq!(
            warning.render("."),
            "/x/config.json is empty or missing after an earlier pass read content from \
             it, as an app partway through saving it would leave it, so pass 2 of 3 wrote \
             nothing"
        );
    }
}
