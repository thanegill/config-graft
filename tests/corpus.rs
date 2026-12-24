//! Corpus-driven invariants for the byte-format codecs. The conformance suites
//! and real-world configs (SchemaStore's, and the XML apps' own) are inputs
//! here, not parser tests: the parsers' own crates already run the suites. What
//! is checked is what config-graft adds around them.
//!
//! 1. No input crashes the process. Every run ends in a result or a refusal, and
//!    a file the parser accepts is refused only by a documented limit (the depth
//!    cap, a non-mapping root, a YAML or XML construct config-graft does not
//!    reconcile, a YAML integer past 64 bits, YAML aliases past the expansion
//!    budget). No suite nests deep enough to reach the depth caps, or shares
//!    enough to reach the expansion budget, so each test adds well-formed
//!    documents on both sides of them.
//! 2. A file that does not parse is never treated as empty: as TARGET, with a
//!    one-key DESIRED that such a reading would write over it, the run exits 1
//!    with the file untouched; as DESIRED it writes nothing. The exception is a
//!    file of only whitespace: as TARGET, SPEC 7 treats it as absent, a first
//!    apply, and as DESIRED, where the empty document is blank, it manages
//!    nothing.
//! 3. A run that changes nothing writes nothing. A mapping reconciled with an
//!    empty DESIRED, and with itself as DESIRED (no BASE either time), is left
//!    byte-identical, or the run refuses or warns, which is counted.
//! 4. For a format that edits in place and can say what one more key looks
//!    like in a given file (XML), a file it reads, reconciled with itself plus
//!    that key as DESIRED, is written, and the same run again then changes
//!    nothing; or the edit is refused, which is counted.
//! 5. Likewise for a removal: a file it reads, reconciled with itself less the
//!    last two of its root's three or more child elements as DESIRED and
//!    itself as BASE, is written, and the next run, with that DESIRED as BASE,
//!    changes nothing; or the run changes nothing (what was dropped is also
//!    held elsewhere) or refuses, which is counted.
//!
//! The tests are `#[ignore]`d so plain `cargo test` stays hermetic and fast; the
//! `corpus` flake check (`tests/corpus.nix`) runs them with `--ignored` and each
//! `CORPUS_*` variable naming a pinned suite. Every test asserts exactly how many
//! files it exercised and how each run ended, so a missing or emptied corpus
//! fails instead of passing.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

mod common;
use common::{Fixture, BIN};

const RUN_TIMEOUT: Duration = Duration::from_secs(60);

/// The crate's `format::MAX_DEPTH`, which it does not export.
const MAX_DEPTH: usize = 512;

/// A format's subcommand and two DESIRED documents: `empty`, the no-op, and
/// `probe`, one key, given to a malformed TARGET so that reading it as empty
/// would write the key over it. `with_probe`, for invariant 4, is a file with
/// one key added, and `pruned`, for invariant 5, one with keys removed, when
/// the format can say where.
struct Codec {
    name: &'static str,
    empty: &'static [u8],
    probe: &'static [u8],
    with_probe: Option<Rewrite>,
    pruned: Option<Rewrite>,
}

/// A file rewritten for an invariant, or `None` where there is nothing to do.
type Rewrite = fn(&[u8]) -> Option<Vec<u8>>;

const JSON: Codec = Codec {
    name: "json",
    empty: b"{}",
    probe: br#"{"config-graft-probe": 1}"#,
    with_probe: None,
    pruned: None,
};
const YAML: Codec = Codec {
    name: "yaml",
    empty: b"{}\n",
    probe: b"config-graft-probe: 1\n",
    with_probe: None,
    pruned: None,
};
const TOML: Codec = Codec {
    name: "toml",
    empty: b"",
    probe: b"config-graft-probe = 1\n",
    with_probe: None,
    pruned: None,
};
const XML: Codec = Codec {
    name: "xml",
    empty: b"",
    probe: b"<config-graft-probe>1</config-graft-probe>",
    with_probe: Some(xml_with_probe),
    pruned: Some(xml_pruned),
};

/// `bytes` as UTF-8 text, its byte-order mark apart, and parsed, or `None` if
/// roxmltree cannot read it (an XML 1.1 document, say), which the run reports
/// for itself.
fn xml_document(bytes: &[u8]) -> Option<(&'static str, &str, roxmltree::Document<'_>)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let (bom, text) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text),
    };
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..roxmltree::ParsingOptions::default()
    };
    let document = roxmltree::Document::parse_with_options(text, options).ok()?;
    Some((bom, text, document))
}

/// `bytes`, an XML document, without its root element's last two child
/// elements (as written, the whitespace around them kept), or `None` where it
/// has fewer than three. One stays, so the root holds child elements in every
/// input and the whitespace left where the two stood is layout in all of them
/// (SPEC 5a): with none left, DESIRED's would be a value the next run writes.
fn xml_pruned(bytes: &[u8]) -> Option<Vec<u8>> {
    let (bom, text, document) = xml_document(bytes)?;
    let children: Vec<_> = document
        .root_element()
        .children()
        .filter(roxmltree::Node::is_element)
        .collect();
    let dropped = &children[children.len().checked_sub(2).filter(|&kept| kept > 0)?..];
    let mut pruned = String::from(bom);
    let mut at = 0;
    for child in dropped {
        pruned.push_str(&text[at..child.range().start]);
        at = child.range().end;
    }
    pruned.push_str(&text[at..]);
    Some(pruned.into_bytes())
}

/// `bytes`, an XML document, with a `<config-graft-probe>` element last in its
/// root element, or `None` if roxmltree cannot read it.
fn xml_with_probe(bytes: &[u8]) -> Option<Vec<u8>> {
    const PROBE: &str = "<config-graft-probe>1</config-graft-probe>";
    let (bom, text, document) = xml_document(bytes)?;
    let range = document.root_element().range();
    let element = &text[range.clone()];
    let with_probe = match element.strip_suffix("/>") {
        Some(start_tag) => {
            let name_end = element[1..]
                .find(|c: char| c.is_whitespace() || c == '/')
                .map_or(element.len(), |end| end + 1);
            format!(
                "{}>{PROBE}</{}>",
                start_tag.trim_end(),
                &element[1..name_end]
            )
        }
        None => {
            let end_tag = element.rfind("</")?;
            format!("{}{PROBE}{}", &element[..end_tag], &element[end_tag..])
        }
    };
    Some(
        format!(
            "{bom}{}{with_probe}{}",
            &text[..range.start],
            &text[range.end..]
        )
        .into_bytes(),
    )
}
const PLIST: Codec = Codec {
    name: "plist",
    empty: br#"<plist version="1.0"><dict/></plist>"#,
    probe: br#"<plist version="1.0"><dict><key>config-graft-probe</key><integer>1</integer></dict></plist>"#,
    with_probe: None,
    pruned: None,
};

/// Why a run exited 1, read from its message.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Refusal {
    Syntax,
    /// DESIRED is absent or blank.
    Absent,
    TooDeep,
    /// Its shared values would be copied past the expansion budget.
    TooLarge,
    NotMapping,
    /// An XML TARGET whose root element is not DESIRED's: one the parser read,
    /// held against the probe's root.
    RootMismatch,
    Unsupported(String),
    IntegerOutOfRange,
    UnsafeEdit,
    Other(String),
}

impl Refusal {
    fn classify(stderr: &str) -> Refusal {
        if stderr.contains("levels config-graft reads")
            || stderr.contains("elements config-graft reads")
        {
            Refusal::TooDeep
        } else if stderr.contains("once each value it shares is copied") {
            Refusal::TooLarge
        } else if stderr.contains(" has the root element <") {
            Refusal::RootMismatch
        } else if stderr.contains("but its root is not") || stderr.contains("DESIRED must be") {
            Refusal::NotMapping
        } else if let Some((_, what)) = stderr.split_once("config-graft cannot reconcile ") {
            Refusal::Unsupported(what.split(';').next().unwrap_or(what).to_owned())
        } else if stderr.contains("outside the 64-bit range") {
            Refusal::IntegerOutOfRange
        } else if stderr.contains("cannot safely edit this") {
            Refusal::UnsafeEdit
        } else if stderr.contains("is not valid ") {
            Refusal::Syntax
        } else if stderr.contains("does not exist or is empty") {
            Refusal::Absent
        } else {
            Refusal::Other(stderr.lines().next().unwrap_or_default().to_owned())
        }
    }

    /// Whether this refusal is one SPEC documents for a file its parser accepts.
    fn is_documented_limit(&self) -> bool {
        matches!(
            self,
            Refusal::TooDeep
                | Refusal::TooLarge
                | Refusal::NotMapping
                | Refusal::Unsupported(_)
                | Refusal::IntegerOutOfRange
        )
    }
}

/// How one config-graft run ended, judged from its exit status and what it left
/// in its scratch directory.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    /// Exit 0, TARGET not written (same bytes, inode and mtime) or still absent.
    Unchanged,
    /// Exit 0, TARGET written, with or without a warning on stderr saying why.
    Wrote { warned: bool },
    /// Exit 1, TARGET not written and nothing else left behind.
    Refused(Refusal),
    /// Anything else: a crash, a timeout, another exit code, a refusal that still
    /// changed TARGET, or a stray file.
    Broken(String),
}

impl Outcome {
    fn label(&self) -> String {
        match self {
            Outcome::Unchanged => "unchanged".into(),
            Outcome::Wrote { warned: false } => "wrote".into(),
            Outcome::Wrote { warned: true } => "wrote, warned".into(),
            Outcome::Refused(Refusal::Unsupported(what)) => format!("refused: unsupported {what}"),
            Outcome::Refused(Refusal::Other(_)) => "refused: other".into(),
            Outcome::Refused(r) => format!("refused: {r:?}"),
            Outcome::Broken(_) => "BROKEN".into(),
        }
    }
}

/// Run `format` over TARGET `target` (absent when `None`) toward `desired`, with
/// no BASE, in a scratch directory of its own.
fn reconcile(format: &str, target: Option<&[u8]>, desired: &[u8]) -> Outcome {
    reconcile_keeping(format, target, desired, None).0
}

/// [`reconcile`], with `base` as BASE when given, and what TARGET holds
/// afterwards.
fn reconcile_keeping(
    format: &str,
    target: Option<&[u8]>,
    desired: &[u8],
    base: Option<&[u8]>,
) -> (Outcome, Option<Vec<u8>>) {
    let fx = Fixture::new(format);
    let (target_path, desired_path, base_path) = (fx.target(), fx.desired(), fx.base());
    let base_path = base.map(|bytes| {
        fs::write(&base_path, bytes).unwrap();
        base_path
    });
    let outcome = run_in(
        format,
        &target_path,
        &desired_path,
        base_path.as_deref(),
        target,
        desired,
    );
    (outcome, fs::read(&target_path).ok())
}

/// [`reconcile`] in `fx`'s scratch directory.
fn run_in(
    format: &str,
    target_path: &Path,
    desired_path: &Path,
    base_path: Option<&Path>,
    target: Option<&[u8]>,
    desired: &[u8],
) -> Outcome {
    let dir = target_path.parent().unwrap();
    if let Some(bytes) = target {
        fs::write(target_path, bytes).unwrap();
    }
    fs::write(desired_path, desired).unwrap();
    let before = written_state(target_path);

    let mut stderr_file = tempfile::tempfile().unwrap();
    let mut child = Command::new(BIN)
        .args([
            format,
            target_path.to_str().unwrap(),
            desired_path.to_str().unwrap(),
        ])
        .args(base_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_file.try_clone().unwrap())
        .spawn()
        .expect("spawn config-graft");
    let started = Instant::now();
    let mut pause = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > RUN_TIMEOUT {
            child.kill().unwrap();
            child.wait().unwrap();
            return Outcome::Broken(format!("timed out after {RUN_TIMEOUT:?}"));
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    };
    let mut stderr = Vec::new();
    stderr_file.rewind().unwrap();
    stderr_file.read_to_end(&mut stderr).unwrap();
    let stderr = String::from_utf8_lossy(&stderr);

    let crashed = status.code().is_none_or(|code| code == 101)
        || stderr.contains("panicked at")
        || stderr.contains("overflowed its stack");
    if crashed {
        return Outcome::Broken(format!("crashed ({status}): {}", tail(&stderr)));
    }
    let strays: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| *path != target_path && *path != desired_path && Some(&**path) != base_path)
        .collect();
    if !strays.is_empty() {
        return Outcome::Broken(format!("left {strays:?} behind"));
    }
    let untouched = written_state(target_path) == before;
    match (status.code(), untouched) {
        (Some(0), true) => Outcome::Unchanged,
        (Some(0), false) => Outcome::Wrote {
            warned: stderr.contains("config-graft: warning: "),
        },
        (Some(1), true) => Outcome::Refused(Refusal::classify(&stderr)),
        (Some(1), false) => {
            Outcome::Broken(format!("refused, but TARGET changed: {}", tail(&stderr)))
        }
        (code, _) => Outcome::Broken(format!("exit {code:?}: {}", tail(&stderr))),
    }
}

/// What a write to `path` would change: its bytes, and the inode and mtime that
/// betray a rewrite of the same bytes. `None` while there is no file.
fn written_state(path: &Path) -> Option<(Vec<u8>, u64, i64, i64)> {
    let meta = fs::symlink_metadata(path).ok()?;
    Some((
        fs::read(path).unwrap(),
        meta.ino(),
        meta.mtime(),
        meta.mtime_nsec(),
    ))
}

fn tail(stderr: &str) -> String {
    let lines: Vec<_> = stderr.lines().collect();
    lines[lines.len().saturating_sub(3)..].join(" | ")
}

/// What a suite says about a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// Well-formed: invariants 1 and 3.
    Valid,
    /// Malformed: invariant 2.
    Invalid,
    /// The suite leaves it to the parser (JSONTestSuite's `i_`), or it reaches
    /// what config-graft refuses by design (the W3C tests that are not
    /// `not-wf`, through DTDs and encodings): recorded, and held to invariants
    /// 1 and 3 if it is read.
    Either,
}

struct Case {
    group: &'static str,
    name: String,
    bytes: Vec<u8>,
    expect: Expect,
}

impl Case {
    fn from_file(group: &'static str, root: &Path, path: &Path, expect: Expect) -> Case {
        Case {
            group,
            name: path.strip_prefix(root).unwrap().display().to_string(),
            bytes: fs::read(path).unwrap(),
            expect,
        }
    }
}

/// Every run made for one case, and what about it broke an invariant.
struct Checked {
    runs: Vec<(&'static str, Outcome)>,
    violations: Vec<String>,
}

/// Run `case` through the invariants for its expectation.
fn check(codec: &Codec, case: &Case) -> Checked {
    let format = codec.name;
    let mut runs = Vec::new();
    let mut violations = Vec::new();

    let desired = match case.expect {
        Expect::Invalid => codec.probe,
        Expect::Valid | Expect::Either => codec.empty,
    };
    let as_target = reconcile(format, Some(&case.bytes), desired);
    runs.push(("target", as_target.clone()));
    if let Outcome::Broken(why) = &as_target {
        violations.push(format!("as TARGET: {why}"));
    }

    // SPEC 7: a TARGET of nothing but whitespace (space, tab, LF and CR only) is
    // absent, so a first apply.
    let blank = case
        .bytes
        .iter()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'));
    let read = if blank {
        if !matches!(as_target, Outcome::Unchanged | Outcome::Wrote { .. }) {
            violations.push(format!("blank TARGET is a first apply, got {as_target:?}"));
        }
        false
    } else {
        match (&as_target, case.expect) {
            (Outcome::Unchanged, Expect::Invalid) => {
                violations.push("as TARGET: a malformed file was read and the run exited 0".into());
                false
            }
            (Outcome::Unchanged, _) => true,
            (Outcome::Wrote { .. }, _) => {
                violations.push("as TARGET: the file was rewritten".into());
                false
            }
            (Outcome::Refused(r), Expect::Valid) if !r.is_documented_limit() => {
                violations.push(format!("as TARGET: a well-formed file was refused ({r:?})"));
                false
            }
            _ => false,
        }
    };

    // Not a no-op for the engine: an array holding a value twice is a set, so the
    // repeat goes, which SPEC 5 warns about. It must not happen silently.
    if read {
        let as_both = reconcile(format, Some(&case.bytes), &case.bytes);
        runs.push(("self", as_both.clone()));
        if matches!(
            as_both,
            Outcome::Wrote { warned: false } | Outcome::Broken(_)
        ) {
            violations.push(format!("with itself as DESIRED: {as_both:?}"));
        }
    }

    if let Some(desired) = codec
        .with_probe
        .filter(|_| read)
        .and_then(|f| f(&case.bytes))
    {
        let (edited, written) = reconcile_keeping(format, Some(&case.bytes), &desired, None);
        runs.push(("edit", edited.clone()));
        match edited {
            Outcome::Wrote { .. } => {
                let again = reconcile(format, written.as_deref(), &desired);
                if again != Outcome::Unchanged {
                    violations.push(format!("with a key added, a second run: {again:?}"));
                }
            }
            Outcome::Refused(_) => {}
            other => violations.push(format!("with a key added: {other:?}")),
        }
    }

    if let Some(desired) = codec.pruned.filter(|_| read).and_then(|f| f(&case.bytes)) {
        let (pruned, written) =
            reconcile_keeping(format, Some(&case.bytes), &desired, Some(&case.bytes));
        runs.push(("prune", pruned.clone()));
        match pruned {
            Outcome::Wrote { .. } => {
                let (again, _) =
                    reconcile_keeping(format, written.as_deref(), &desired, Some(&desired));
                if again != Outcome::Unchanged {
                    violations.push(format!("with keys pruned, a second run: {again:?}"));
                }
            }
            Outcome::Unchanged | Outcome::Refused(_) => {}
            Outcome::Broken(why) => violations.push(format!("with keys pruned: {why}")),
        }
    }

    if case.expect != Expect::Valid {
        let as_desired = reconcile(format, None, &case.bytes);
        runs.push(("desired", as_desired.clone()));
        match (&as_desired, case.expect) {
            (Outcome::Refused(_), _) => {}
            (Outcome::Wrote { .. }, Expect::Either) => {}
            // Where the empty document is blank (TOML, XML), so is a blank file,
            // and it manages nothing.
            (Outcome::Unchanged, _) if blank && codec.empty.is_empty() => {}
            (other, _) => violations.push(format!("as DESIRED: {other:?}")),
        }
    }
    Checked { runs, violations }
}

/// `f` over `items` on every core, results in input order.
fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut indexed: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            break done;
                        };
                        done.push((index, f(item)));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect()
    });
    indexed.sort_by_key(|(index, _)| *index);
    indexed.into_iter().map(|(_, result)| result).collect()
}

/// How many of a group's files, run in a role (`target`: the empty DESIRED, or
/// the probe for a malformed file; `self`: the file as its own DESIRED;
/// `desired`: no TARGET), ended in the outcome an [`Outcome::label`] names.
type Tally = BTreeMap<(String, String, String), usize>;

/// The files behind each [`Tally`] entry.
type Outcomes<'a> = BTreeMap<(String, String, String), Vec<&'a str>>;

/// The files of `group` whose `role` run ended in the outcome `label` names.
fn files<'a>(outcomes: &Outcomes<'a>, group: &str, role: &str, label: &str) -> Vec<&'a str> {
    outcomes
        .get(&(group.into(), role.into(), label.into()))
        .cloned()
        .unwrap_or_default()
}

/// Run every case, and fail on any violation, or if the files each group held or
/// the tally of outcomes differ from `exercised` and `expected`. The suites are
/// pinned, so the counts are exact: a refusal or warned rewrite that appears or
/// goes away is a change to review, and an empty corpus cannot pass.
fn exercise<'a>(
    codec: &Codec,
    cases: &'a [Case],
    exercised: &[(&str, usize)],
    expected: &[(&str, &str, &str, usize)],
) -> Outcomes<'a> {
    let format = codec.name;
    // A probe that did not parse would be refused in place of every malformed
    // TARGET, and invariant 2 would pass whatever the TARGET read did.
    assert_eq!(
        reconcile(format, None, codec.probe),
        Outcome::Wrote { warned: false },
        "the {format} probe is not a DESIRED config-graft applies"
    );
    let checked = par_map(cases, |case| check(codec, case));

    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    let mut names: Outcomes = BTreeMap::new();
    let mut violations = Vec::new();
    for (case, result) in cases.iter().zip(&checked) {
        *seen.entry(case.group).or_default() += 1;
        for (role, outcome) in &result.runs {
            names
                .entry((case.group.into(), role.to_string(), outcome.label()))
                .or_default()
                .push(&case.name);
        }
        for violation in &result.violations {
            violations.push(format!("{} {}: {violation}", case.group, case.name));
        }
    }

    let tally: Tally = names.iter().map(|(k, v)| (k.clone(), v.len())).collect();
    let mut summary = format!("{format}: files exercised {seen:?}\n");
    for ((group, role, label), files) in &names {
        let examples = files.iter().take(3).copied().collect::<Vec<_>>().join(", ");
        summary += &format!(
            "    ({group:?}, {role:?}, {label:?}, {}),  // e.g. {examples}\n",
            files.len()
        );
    }
    eprintln!("{summary}");

    assert!(
        violations.is_empty(),
        "{} violation(s):\n{}\n\n{summary}",
        violations.len(),
        violations.join("\n")
    );
    let exercised: BTreeMap<&str, usize> = exercised.iter().copied().collect();
    assert_eq!(seen, exercised, "files exercised per group");
    let expected: Tally = expected
        .iter()
        .map(|(group, role, label, n)| {
            ((group.to_string(), role.to_string(), label.to_string()), *n)
        })
        .collect();
    assert_eq!(tally, expected, "outcome tally; this run's:\n{summary}");
    names
}

fn corpus_root(var: &str) -> PathBuf {
    let root = std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| {
        panic!("{var} is unset; the `corpus` flake check sets it to the pinned suite")
    });
    assert!(root.is_dir(), "{var}={} is not a directory", root.display());
    root
}

/// Every regular file under `dir`, recursively, in sorted order. Symlinks are
/// skipped: yaml-test-suite links each case again under `name/` and `tags/`.
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    files
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.contains(&e))
}

/// SchemaStore's `src/test/<schema>/*` files with one of `extensions`: real
/// configs its CI validates, so all well-formed.
fn schemastore_cases(extensions: &[&str]) -> Vec<Case> {
    let root = corpus_root("CORPUS_SCHEMASTORE");
    files_under(&root.join("src/test"))
        .into_iter()
        .filter(|path| has_extension(path, extensions))
        .map(|path| Case::from_file("schemastore", &root, &path, Expect::Valid))
        .collect()
}

#[test]
#[ignore = "needs the corpora; run by the `corpus` flake check"]
fn json_corpus() {
    let suite = corpus_root("CORPUS_JSON_TEST_SUITE");
    let mut cases: Vec<Case> = files_under(&suite.join("test_parsing"))
        .into_iter()
        .filter(|path| has_extension(path, &["json"]))
        .map(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let (group, expect) = match &name[..2] {
                "y_" => ("JSONTestSuite y_", Expect::Valid),
                "n_" => ("JSONTestSuite n_", Expect::Invalid),
                "i_" => ("JSONTestSuite i_", Expect::Either),
                _ => panic!("unexpected JSONTestSuite file {name}"),
            };
            Case::from_file(group, &suite, &path, expect)
        })
        .collect();
    cases.extend(schemastore_cases(&["json"]));
    for containers in [MAX_DEPTH, MAX_DEPTH + 1, 100_000] {
        let arrays = containers - 1;
        let text = format!("{{\"a\":{}1{}}}", "[".repeat(arrays), "]".repeat(arrays));
        cases.push(built(
            &format!("deep-{containers}"),
            text.into_bytes(),
            Expect::Valid,
        ));
    }
    let outcomes = exercise(
        &JSON,
        &cases,
        &[
            ("JSONTestSuite i_", 35),
            ("JSONTestSuite n_", 188),
            ("JSONTestSuite y_", 95),
            ("built", 3),
            ("schemastore", 1639),
        ],
        &[
            ("JSONTestSuite i_", "desired", "refused: NotMapping", 11),
            ("JSONTestSuite i_", "desired", "refused: Syntax", 24),
            ("JSONTestSuite i_", "target", "refused: NotMapping", 11),
            ("JSONTestSuite i_", "target", "refused: Syntax", 24),
            ("JSONTestSuite n_", "desired", "refused: Absent", 2),
            ("JSONTestSuite n_", "desired", "refused: Syntax", 184),
            ("JSONTestSuite n_", "desired", "refused: TooDeep", 2),
            ("JSONTestSuite n_", "target", "refused: Syntax", 184),
            ("JSONTestSuite n_", "target", "refused: TooDeep", 2),
            ("JSONTestSuite n_", "target", "wrote", 2),
            ("JSONTestSuite y_", "self", "unchanged", 12),
            ("JSONTestSuite y_", "target", "refused: NotMapping", 83),
            ("JSONTestSuite y_", "target", "unchanged", 12),
            ("built", "self", "unchanged", 1),
            ("built", "target", "refused: TooDeep", 2),
            ("built", "target", "unchanged", 1),
            ("schemastore", "self", "unchanged", 1587),
            ("schemastore", "self", "wrote, warned", 32),
            ("schemastore", "target", "refused: NotMapping", 20),
            ("schemastore", "target", "unchanged", 1619),
        ],
    );
    let too_deep = "refused: TooDeep";
    assert_eq!(
        files(&outcomes, "JSONTestSuite n_", "target", too_deep),
        [
            "test_parsing/n_structure_100000_opening_arrays.json",
            "test_parsing/n_structure_open_array_object.json",
        ]
    );
    assert_eq!(
        files(&outcomes, "built", "target", too_deep),
        ["deep-513", "deep-100000"]
    );
}

#[test]
#[ignore = "needs the corpora; run by the `corpus` flake check"]
fn yaml_corpus() {
    let suite = corpus_root("CORPUS_YAML_TEST_SUITE");
    let mut cases: Vec<Case> = files_under(&suite)
        .into_iter()
        .filter(|path| path.file_name().is_some_and(|n| n == "in.yaml"))
        .map(|path| {
            let (group, expect) = if path.with_file_name("error").exists() {
                ("yaml-test-suite error", Expect::Invalid)
            } else {
                ("yaml-test-suite valid", Expect::Valid)
            };
            Case::from_file(group, &suite, &path, expect)
        })
        .collect();
    cases.extend(schemastore_cases(&["yaml", "yml"]));
    for containers in [MAX_DEPTH, MAX_DEPTH + 1, 100_000] {
        let text = format!("a:\n  {}1\n", "- ".repeat(containers - 1));
        cases.push(built(
            &format!("deep-{containers}"),
            text.into_bytes(),
            Expect::Valid,
        ));
    }
    // No line nests past 301, but `*d` stands for 300 more levels where it is used.
    let aliased = format!("x: &d\n  {0}1\ny:\n  {0}*d\n", "- ".repeat(300));
    cases.push(built(
        "alias-past-the-cap",
        aliased.into_bytes(),
        Expect::Valid,
    ));
    // Each line after the first is ten aliases to the line before, so the last
    // of `levels` such lines expands to 10^(levels + 1) values: four lines stay
    // inside the budget, five go past it. As its own DESIRED the smaller one is
    // rewritten with a warning, since its sequences repeat a value and an array
    // is a set.
    for (name, levels) in [("aliases-within-the-budget", 4), ("alias-bomb", 5)] {
        let mut text = String::from("l0: &l0 [x, x, x, x, x, x, x, x, x, x]\n");
        for level in 1..=levels {
            let aliases = vec![format!("*l{}", level - 1); 10].join(", ");
            text.push_str(&format!("l{level}: &l{level} [{aliases}]\n"));
        }
        cases.push(built(name, text.into_bytes(), Expect::Valid));
    }
    let outcomes = exercise(
        &YAML,
        &cases,
        &[
            ("built", 6),
            ("schemastore", 606),
            ("yaml-test-suite error", 94),
            ("yaml-test-suite valid", 308),
        ],
        &[
            ("built", "self", "unchanged", 1),
            ("built", "self", "wrote, warned", 1),
            ("built", "target", "refused: TooDeep", 3),
            ("built", "target", "refused: TooLarge", 1),
            ("built", "target", "unchanged", 2),
            ("schemastore", "self", "unchanged", 592),
            ("schemastore", "self", "wrote, warned", 5),
            ("schemastore", "target", "refused: IntegerOutOfRange", 1),
            ("schemastore", "target", "refused: NotMapping", 7),
            (
                "schemastore",
                "target",
                "refused: unsupported a null mapping key",
                1,
            ),
            ("schemastore", "target", "unchanged", 597),
            ("yaml-test-suite error", "desired", "refused: Syntax", 94),
            ("yaml-test-suite error", "target", "refused: Syntax", 94),
            ("yaml-test-suite valid", "self", "unchanged", 124),
            (
                "yaml-test-suite valid",
                "target",
                "refused: NotMapping",
                125,
            ),
            (
                "yaml-test-suite valid",
                "target",
                "refused: unsupported a mapping key that is a mapping or sequence",
                15,
            ),
            (
                "yaml-test-suite valid",
                "target",
                "refused: unsupported a tagged mapping key",
                2,
            ),
            (
                "yaml-test-suite valid",
                "target",
                "refused: unsupported a null mapping key",
                9,
            ),
            (
                "yaml-test-suite valid",
                "target",
                "refused: unsupported a tagged value",
                13,
            ),
            (
                "yaml-test-suite valid",
                "target",
                "refused: unsupported more than one document",
                19,
            ),
            ("yaml-test-suite valid", "target", "unchanged", 124),
            ("yaml-test-suite valid", "target", "wrote", 1),
        ],
    );
    assert_eq!(
        files(&outcomes, "built", "target", "refused: TooDeep"),
        ["deep-513", "deep-100000", "alias-past-the-cap"]
    );
    assert_eq!(
        files(&outcomes, "built", "target", "refused: TooLarge"),
        ["alias-bomb"]
    );
    assert_eq!(
        files(&outcomes, "built", "self", "wrote, warned"),
        ["aliases-within-the-budget"]
    );
    assert_eq!(
        files(
            &outcomes,
            "schemastore",
            "target",
            "refused: IntegerOutOfRange"
        ),
        ["src/test/tmuxinator/sample_literals_as_window_name.yml"]
    );
    assert_eq!(
        files(
            &outcomes,
            "schemastore",
            "target",
            "refused: unsupported a null mapping key"
        ),
        ["src/test/tmuxinator/nameless_window.yml"]
    );
}

#[test]
#[ignore = "needs the corpora; run by the `corpus` flake check"]
fn toml_corpus() {
    let suite = corpus_root("CORPUS_TOML_TEST");
    let tests = suite.join("tests");
    let listed = fs::read_to_string(tests.join("files-toml-1.0.0")).unwrap();
    let mut cases: Vec<Case> = listed
        .lines()
        .filter(|line| line.ends_with(".toml"))
        .map(|line| {
            let (group, expect) = if line.starts_with("valid/") {
                ("toml-test valid", Expect::Valid)
            } else {
                ("toml-test invalid", Expect::Invalid)
            };
            Case::from_file(group, &tests, &tests.join(line), expect)
        })
        .collect();
    cases.extend(schemastore_cases(&["toml"]));
    // toml_edit stops at its own recursion limit, 80 arrays below a key, and
    // reports that as a syntax error; config-graft adds no cap of its own.
    for (arrays, expect) in [
        (79, Expect::Valid),
        (80, Expect::Either),
        (100_000, Expect::Either),
    ] {
        let text = format!("a = {}1{}\n", "[".repeat(arrays), "]".repeat(arrays));
        cases.push(built(&format!("deep-{arrays}"), text.into_bytes(), expect));
    }
    exercise(
        &TOML,
        &cases,
        &[
            ("built", 3),
            ("schemastore", 183),
            ("toml-test invalid", 474),
            ("toml-test valid", 205),
        ],
        &[
            ("built", "desired", "refused: Syntax", 2),
            ("built", "self", "unchanged", 1),
            ("built", "target", "refused: Syntax", 2),
            ("built", "target", "unchanged", 1),
            ("schemastore", "self", "unchanged", 181),
            ("schemastore", "self", "wrote, warned", 2),
            ("schemastore", "target", "unchanged", 183),
            ("toml-test invalid", "desired", "refused: Syntax", 474),
            ("toml-test invalid", "target", "refused: Syntax", 474),
            ("toml-test valid", "self", "unchanged", 194),
            ("toml-test valid", "self", "wrote, warned", 6),
            ("toml-test valid", "target", "unchanged", 201),
            ("toml-test valid", "target", "wrote", 4),
        ],
    );
}

/// plist has no standard suite, so its inputs are built here: rich documents in
/// both encodings, documents at and past the depth cap, and every truncation of
/// the rich ones, which is what an app caught mid-save leaves behind.
#[test]
#[ignore = "thousands of runs; run by the `corpus` flake check"]
fn plist_corpus() {
    let xml = to_bytes(&rich_plist(false), false);
    let binary = to_bytes(&rich_plist(true), true);
    let mut cases = vec![
        built("rich.xml", xml.clone(), Expect::Valid),
        built("rich.binary", binary.clone(), Expect::Valid),
        built("empty.xml", to_bytes(&dict(vec![]), false), Expect::Valid),
        built("empty.binary", to_bytes(&dict(vec![]), true), Expect::Valid),
        built(
            "array-root.xml",
            to_bytes(&plist::Value::Array(vec![]), false),
            Expect::Valid,
        ),
        built(
            "array-root.binary",
            to_bytes(&plist::Value::Array(vec![]), true),
            Expect::Valid,
        ),
    ];
    for containers in [MAX_DEPTH, MAX_DEPTH + 1, 50_000] {
        cases.push(built(
            &format!("deep-{containers}.xml"),
            deep_xml(containers),
            Expect::Valid,
        ));
        cases.push(built(
            &format!("deep-{containers}.binary"),
            deep_binary(containers),
            Expect::Valid,
        ));
    }
    // 10^4 strings stays within the expansion budget and 10^6 passes it; 2^40
    // is the case the budget exists for, as a reader without it runs out of memory.
    for (levels, fan) in [(4, 10), (6, 10), (40, 2)] {
        cases.push(built(
            &format!("shared-{levels}x{fan}.binary"),
            shared_binary(levels, fan),
            Expect::Valid,
        ));
    }
    for (encoding, whole) in [("xml", &xml), ("binary", &binary)] {
        for len in 1..whole.len() {
            cases.push(Case {
                group: "truncated",
                name: format!("{encoding}[..{len}]"),
                bytes: whole[..len].to_vec(),
                expect: Expect::Invalid,
            });
        }
    }
    let outcomes = exercise(
        &PLIST,
        &cases,
        &[("built", 15), ("truncated", xml.len() + binary.len() - 2)],
        &[
            ("built", "self", "unchanged", 6),
            ("built", "self", "wrote, warned", 1),
            ("built", "target", "refused: NotMapping", 2),
            ("built", "target", "refused: TooDeep", 4),
            ("built", "target", "refused: TooLarge", 2),
            ("built", "target", "unchanged", 7),
            ("truncated", "desired", "refused: Syntax", 1917),
            ("truncated", "target", "refused: Syntax", 1917),
        ],
    );
    assert_eq!(
        files(&outcomes, "built", "target", "refused: TooDeep"),
        [
            "deep-513.xml",
            "deep-513.binary",
            "deep-50000.xml",
            "deep-50000.binary"
        ]
    );
    assert_eq!(
        files(&outcomes, "built", "target", "refused: TooLarge"),
        ["shared-6x10.binary", "shared-40x2.binary"]
    );
}

/// The W3C XML Conformance Test Suite's tests, from the catalogs `xmlconf.xml`
/// names, grouped by the TYPE each gives: `not-wf` must be refused, and the rest
/// are recorded, since `valid`, `invalid` and `error` tests reach DTD features
/// and encodings config-graft refuses by design. Two kinds of `not-wf` test are
/// recorded too, in groups of their own: one that uses an external entity or
/// DTD, whose error may be there, where config-graft never looks, and one only
/// XML 1.0's editions before the fifth call malformed (its EDITION leaves out
/// 5), which the fifth edition's wider name characters make well-formed. A test
/// a catalog comments out is not run.
fn xml_conformance_cases() -> Vec<Case> {
    let suite = corpus_root("CORPUS_XML_CONFORMANCE");
    let catalog = without_comments(&fs::read_to_string(suite.join("xmlconf.xml")).unwrap());
    let mut cases = Vec::new();
    for entity in catalog.split("<!ENTITY").skip(1) {
        let sub_catalog = quoted_after(entity, "SYSTEM").unwrap();
        assert!(sub_catalog.ends_with(".xml"), "{sub_catalog}");
        let sub_catalog = suite.join(sub_catalog);
        let dir = sub_catalog.parent().unwrap();
        let text = without_comments(&fs::read_to_string(&sub_catalog).unwrap());
        let tests = text
            .split("<TEST")
            .skip(1)
            .filter(|rest| rest.starts_with(char::is_whitespace));
        for test in tests {
            let tag = &test[..test.find('>').unwrap()];
            let kind = quoted_after(tag, "TYPE=").unwrap();
            let uri = quoted_after(tag, "URI=").unwrap();
            let before_fifth_edition = quoted_after(tag, "EDITION=")
                .is_some_and(|editions| !editions.split_whitespace().any(|e| e == "5"));
            let external = quoted_after(tag, "ENTITIES=").is_some_and(|e| e != "none")
                || NOT_WF_IN_AN_EXTERNAL_DTD.contains(&uri);
            let (group, expect) = match kind {
                "not-wf" if before_fifth_edition => {
                    ("W3C not-wf before 5th edition", Expect::Either)
                }
                "not-wf" if external => ("W3C not-wf, external", Expect::Either),
                "not-wf" => ("W3C not-wf", Expect::Invalid),
                "valid" => ("W3C valid", Expect::Either),
                "invalid" => ("W3C invalid", Expect::Either),
                "error" => ("W3C error", Expect::Either),
                other => panic!("unexpected W3C test TYPE {other}"),
            };
            cases.push(Case::from_file(group, &suite, &dir.join(uri), expect));
        }
    }
    cases
}

/// `not-wf` tests whose catalog entry says they use no entities, but whose
/// error is in the external DTD their DOCTYPE names.
const NOT_WF_IN_AN_EXTERNAL_DTD: &[&str] = &["not-wf/P77/ibm77n14.xml"];

fn without_comments(text: &str) -> String {
    let mut kept = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        kept.push_str(&rest[..start]);
        let end = rest[start..].find("-->").expect("an unclosed comment");
        rest = &rest[start + end + "-->".len()..];
    }
    kept + rest
}

/// The quoted value that follows `marker` in `text`, in either quote.
fn quoted_after<'t>(text: &'t str, marker: &str) -> Option<&'t str> {
    let after = text[text.find(marker)? + marker.len()..].trim_start();
    let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    after[1..].split(quote).next()
}

/// Real config `var`'s pinned checkout holds under `dir`, ending in one of
/// `extensions`: all well-formed, and what config-graft is for.
fn real_xml_cases(group: &'static str, var: &str, dir: &str, extensions: &[&str]) -> Vec<Case> {
    let root = corpus_root(var);
    files_under(&root.join(dir))
        .into_iter()
        .filter(|path| has_extension(path, extensions))
        .map(|path| Case::from_file(group, &root, &path, Expect::Valid))
        .collect()
}

#[test]
#[ignore = "needs the corpora; run by the `corpus` flake check"]
fn xml_corpus() {
    let mut cases = xml_conformance_cases();
    cases.extend(real_xml_cases(
        "syncthing",
        "CORPUS_XML_SYNCTHING",
        "lib/config/testdata",
        &["xml"],
    ));
    cases.extend(real_xml_cases(
        "tomcat",
        "CORPUS_XML_TOMCAT",
        "conf",
        &["xml", "xsd"],
    ));
    cases.extend(real_xml_cases(
        "maven",
        "CORPUS_XML_MAVEN",
        "apache-maven/src/assembly/maven/conf",
        &["xml"],
    ));
    cases.extend(real_xml_cases(
        "fontconfig",
        "CORPUS_XML_FONTCONFIG",
        "conf.d",
        &["conf"],
    ));
    // An element counts as two of `MAX_DEPTH`'s levels: it may sit in a list.
    for elements in [MAX_DEPTH / 2, MAX_DEPTH / 2 + 1, 100_000] {
        let text = format!("{}{}", "<a>".repeat(elements), "</a>".repeat(elements));
        cases.push(built(
            &format!("deep-{elements}"),
            text.into_bytes(),
            Expect::Valid,
        ));
    }
    // The parser's check for a repeated attribute is quadratic in their number.
    for attributes in [1024, 1025, 100_000] {
        let text: String = (0..attributes).map(|i| format!(" a{i}='{i}'")).collect();
        cases.push(built(
            &format!("attributes-{attributes}"),
            format!("<r{text}/>").into_bytes(),
            Expect::Valid,
        ));
    }
    let entities: String = (1..10)
        .map(|level| {
            format!(
                "<!ENTITY a{level} \"{}\">",
                format!("&a{};", level - 1).repeat(10)
            )
        })
        .collect();
    cases.push(built(
        "billion-laughs",
        format!("<!DOCTYPE r [<!ENTITY a0 \"lol\">{entities}]><r>&a9;</r>").into_bytes(),
        Expect::Valid,
    ));
    let outcomes = exercise(
        &XML,
        &cases,
        &[
            ("W3C error", 33),
            ("W3C invalid", 242),
            ("W3C not-wf", 1093),
            ("W3C not-wf before 5th edition", 312),
            ("W3C not-wf, external", 93),
            ("W3C valid", 812),
            ("built", 7),
            ("fontconfig", 44),
            ("maven", 2),
            ("syncthing", 19),
            ("tomcat", 7),
        ],
        &[
            ("W3C error", "desired", "refused: Syntax", 9),
            (
                "W3C error",
                "desired",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                2,
            ),
            (
                "W3C error",
                "desired",
                "refused: unsupported an internal DTD subset",
                20,
            ),
            ("W3C error", "desired", "wrote", 2),
            ("W3C error", "edit", "wrote", 2),
            ("W3C error", "self", "unchanged", 2),
            ("W3C error", "target", "refused: Syntax", 9),
            (
                "W3C error",
                "target",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                2,
            ),
            (
                "W3C error",
                "target",
                "refused: unsupported an internal DTD subset",
                20,
            ),
            ("W3C error", "target", "unchanged", 2),
            ("W3C invalid", "desired", "refused: Syntax", 7),
            (
                "W3C invalid",
                "desired",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                4,
            ),
            (
                "W3C invalid",
                "desired",
                "refused: unsupported an internal DTD subset",
                128,
            ),
            ("W3C invalid", "desired", "wrote", 103),
            (
                "W3C invalid",
                "edit",
                "refused: unsupported text beside child elements (mixed content)",
                4,
            ),
            ("W3C invalid", "edit", "wrote", 91),
            ("W3C invalid", "edit", "wrote, warned", 8),
            ("W3C invalid", "self", "unchanged", 95),
            ("W3C invalid", "self", "wrote, warned", 8),
            ("W3C invalid", "target", "refused: Syntax", 7),
            (
                "W3C invalid",
                "target",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                4,
            ),
            (
                "W3C invalid",
                "target",
                "refused: unsupported an internal DTD subset",
                128,
            ),
            ("W3C invalid", "target", "unchanged", 103),
            ("W3C not-wf", "desired", "refused: Syntax", 379),
            (
                "W3C not-wf",
                "desired",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                6,
            ),
            (
                "W3C not-wf",
                "desired",
                "refused: unsupported a namespace prefix the document does not declare",
                3,
            ),
            (
                "W3C not-wf",
                "desired",
                "refused: unsupported an internal DTD subset",
                703,
            ),
            ("W3C not-wf", "desired", "unchanged", 2),
            ("W3C not-wf", "target", "refused: Syntax", 379),
            (
                "W3C not-wf",
                "target",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                6,
            ),
            (
                "W3C not-wf",
                "target",
                "refused: unsupported a namespace prefix the document does not declare",
                3,
            ),
            (
                "W3C not-wf",
                "target",
                "refused: unsupported an internal DTD subset",
                703,
            ),
            ("W3C not-wf", "target", "wrote", 2),
            (
                "W3C not-wf before 5th edition",
                "desired",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                1,
            ),
            (
                "W3C not-wf before 5th edition",
                "desired",
                "refused: unsupported an internal DTD subset",
                309,
            ),
            ("W3C not-wf before 5th edition", "desired", "wrote", 2),
            ("W3C not-wf before 5th edition", "edit", "wrote", 2),
            ("W3C not-wf before 5th edition", "self", "unchanged", 2),
            (
                "W3C not-wf before 5th edition",
                "target",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                1,
            ),
            (
                "W3C not-wf before 5th edition",
                "target",
                "refused: unsupported an internal DTD subset",
                309,
            ),
            ("W3C not-wf before 5th edition", "target", "unchanged", 2),
            ("W3C not-wf, external", "desired", "refused: Syntax", 7),
            (
                "W3C not-wf, external",
                "desired",
                "refused: unsupported an internal DTD subset",
                52,
            ),
            (
                "W3C not-wf, external",
                "desired",
                "refused: unsupported text beside child elements (mixed content)",
                8,
            ),
            ("W3C not-wf, external", "desired", "wrote", 26),
            (
                "W3C not-wf, external",
                "edit",
                "refused: unsupported text beside child elements (mixed content)",
                2,
            ),
            ("W3C not-wf, external", "edit", "wrote", 24),
            ("W3C not-wf, external", "self", "unchanged", 26),
            ("W3C not-wf, external", "target", "refused: Syntax", 7),
            (
                "W3C not-wf, external",
                "target",
                "refused: unsupported an internal DTD subset",
                52,
            ),
            (
                "W3C not-wf, external",
                "target",
                "refused: unsupported text beside child elements (mixed content)",
                8,
            ),
            ("W3C not-wf, external", "target", "unchanged", 26),
            ("W3C valid", "desired", "refused: Syntax", 23),
            (
                "W3C valid",
                "desired",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                9,
            ),
            (
                "W3C valid",
                "desired",
                "refused: unsupported an internal DTD subset",
                721,
            ),
            (
                "W3C valid",
                "desired",
                "refused: unsupported text beside child elements (mixed content)",
                6,
            ),
            ("W3C valid", "desired", "wrote", 53),
            (
                "W3C valid",
                "edit",
                "refused: unsupported text beside child elements (mixed content)",
                6,
            ),
            ("W3C valid", "edit", "wrote", 46),
            ("W3C valid", "edit", "wrote, warned", 1),
            ("W3C valid", "prune", "wrote, warned", 1),
            ("W3C valid", "self", "unchanged", 52),
            ("W3C valid", "self", "wrote, warned", 1),
            ("W3C valid", "target", "refused: Syntax", 23),
            (
                "W3C valid",
                "target",
                "refused: unsupported a document declared in an encoding other than UTF-8",
                9,
            ),
            (
                "W3C valid",
                "target",
                "refused: unsupported an internal DTD subset",
                721,
            ),
            (
                "W3C valid",
                "target",
                "refused: unsupported text beside child elements (mixed content)",
                6,
            ),
            ("W3C valid", "target", "unchanged", 53),
            ("built", "edit", "wrote", 2),
            ("built", "self", "unchanged", 2),
            ("built", "target", "refused: TooDeep", 2),
            (
                "built",
                "target",
                "refused: unsupported an element with more than 1024 attributes",
                2,
            ),
            (
                "built",
                "target",
                "refused: unsupported an internal DTD subset",
                1,
            ),
            ("built", "target", "unchanged", 2),
            ("fontconfig", "edit", "wrote", 43),
            ("fontconfig", "prune", "wrote", 15),
            ("fontconfig", "self", "unchanged", 43),
            (
                "fontconfig",
                "target",
                "refused: unsupported a namespace prefix the document does not declare",
                1,
            ),
            ("fontconfig", "target", "unchanged", 43),
            ("maven", "edit", "wrote", 2),
            ("maven", "prune", "wrote", 1),
            ("maven", "self", "unchanged", 2),
            ("maven", "target", "unchanged", 2),
            ("syncthing", "edit", "wrote", 17),
            ("syncthing", "edit", "wrote, warned", 2),
            ("syncthing", "prune", "wrote", 11),
            ("syncthing", "self", "unchanged", 17),
            ("syncthing", "self", "wrote, warned", 2),
            ("syncthing", "target", "unchanged", 19),
            ("tomcat", "edit", "wrote", 7),
            ("tomcat", "prune", "wrote", 3),
            ("tomcat", "self", "unchanged", 7),
            ("tomcat", "target", "unchanged", 7),
        ],
    );
    assert_eq!(
        files(&outcomes, "built", "target", "refused: TooDeep"),
        ["deep-257", "deep-100000"]
    );
    assert_eq!(
        files(
            &outcomes,
            "built",
            "target",
            "refused: unsupported an internal DTD subset"
        ),
        ["billion-laughs"]
    );
    assert_eq!(
        files(
            &outcomes,
            "built",
            "target",
            "refused: unsupported an element with more than 1024 attributes"
        ),
        ["attributes-1025", "attributes-100000"]
    );
    assert_eq!(
        files(
            &outcomes,
            "fontconfig",
            "target",
            "refused: unsupported a namespace prefix the document does not declare"
        ),
        ["conf.d/48-guessfamily.conf"]
    );
    assert_eq!(
        files(&outcomes, "syncthing", "self", "wrote, warned"),
        [
            "lib/config/testdata/dupdevices.xml",
            "lib/config/testdata/dupfolders.xml"
        ]
    );
    // The parser reads a reference to a surrogate as U+FFFD; the codec refuses it.
    assert!(
        files(&outcomes, "W3C not-wf", "target", "refused: Syntax").contains(&"oasis/p66fail6.xml")
    );
    assert_eq!(
        files(&outcomes, "W3C not-wf", "target", "wrote"),
        ["xmltest/not-wf/sa/050.xml", "oasis/p39fail3.xml"]
    );
}

fn built(name: &str, bytes: Vec<u8>, expect: Expect) -> Case {
    Case {
        group: "built",
        name: name.into(),
        bytes,
        expect,
    }
}

fn dict(pairs: Vec<(&str, plist::Value)>) -> plist::Value {
    plist::Value::Dictionary(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn to_bytes(value: &plist::Value, binary: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    if binary {
        value.to_writer_binary(&mut bytes).unwrap();
    } else {
        value.to_writer_xml(&mut bytes).unwrap();
    }
    bytes
}

/// A document holding each plist type, nested. The binary one adds what XML
/// cannot carry: a sub-second date, a UID, and an ESC in a string (the
/// `NSUserKeyEquivalents` separator).
fn rich_plist(binary: bool) -> plist::Value {
    use plist::Value;
    let date = |secs: f64| {
        Value::Date(plist::Date::from(
            std::time::UNIX_EPOCH + Duration::from_secs_f64(secs),
        ))
    };
    let record = |id: i64, name: &str| {
        dict(vec![
            ("id", Value::Integer(id.into())),
            ("name", Value::String(name.into())),
        ])
    };
    let mut pairs = vec![
        ("string", Value::String("hello".into())),
        (
            "unicode",
            Value::String("h\u{e9}llo \u{2603} \u{1d11e}".into()),
        ),
        ("empty-string", Value::String(String::new())),
        ("integer", Value::Integer(42.into())),
        ("negative", Value::Integer((-7).into())),
        ("u64-max", Value::Integer(u64::MAX.into())),
        ("real", Value::Real(3.25)),
        ("whole-real", Value::Real(1.0)),
        ("true", Value::Boolean(true)),
        ("false", Value::Boolean(false)),
        ("date", date(1_700_000_000.0)),
        ("data", Value::Data(vec![0, 1, 2, 0xfe, 0xff])),
        ("empty-data", Value::Data(Vec::new())),
        ("empty-dict", dict(vec![])),
        ("empty-array", Value::Array(Vec::new())),
        (
            "array",
            Value::Array(vec![
                Value::Integer(1.into()),
                Value::String("two".into()),
                Value::Array(vec![Value::Real(0.5)]),
                dict(vec![("k", Value::Boolean(false))]),
            ]),
        ),
        (
            "records",
            Value::Array(vec![record(1, "a"), record(2, "b")]),
        ),
        (
            "nested",
            dict(vec![(
                "a",
                dict(vec![("b", dict(vec![("c", Value::Integer(1.into()))]))]),
            )]),
        ),
    ];
    if binary {
        pairs.push(("sub-second-date", date(1_700_000_000.25)));
        pairs.push(("uid", Value::Uid(plist::Uid::new(7))));
        pairs.push(("escape", Value::String("\u{1b}[A".into())));
    }
    dict(pairs)
}

/// A root dictionary holding `containers - 1` more dictionaries, one inside the
/// next, as text: a `plist::Value` this deep would overflow the stack on drop.
fn deep_xml(containers: usize) -> Vec<u8> {
    format!(
        "<plist version=\"1.0\">{}<integer>1</integer>{}</plist>",
        "<dict><key>a</key>".repeat(containers),
        "</dict>".repeat(containers)
    )
    .into_bytes()
}

fn ref_to(index: usize) -> [u8; 4] {
    u32::try_from(index).unwrap().to_be_bytes()
}

/// A root dictionary `{"a": [[...[1]...]]}` holding `containers - 1` arrays, as
/// a binary plist encoded by hand for the same reason as [`deep_xml`].
fn deep_binary(containers: usize) -> Vec<u8> {
    let arrays = containers - 1;
    let mut objects: Vec<Vec<u8>> = vec![
        [&[0xd1][..], &ref_to(1), &ref_to(2)].concat(),
        vec![0x51, b'a'],
    ];
    objects.extend((0..arrays).map(|i| [&[0xa1][..], &ref_to(3 + i)].concat()));
    objects.push(vec![0x10, 1]);
    binary_plist(&objects)
}

/// A root dictionary `{"a": ...}` whose `...` is `levels` arrays, each referring
/// `fan` times to the next and the last `fan` times to the string `"x"`: a file
/// of a few hundred bytes that a reader copying every shared object expands to
/// `fan` to the power `levels` strings.
fn shared_binary(levels: usize, fan: u8) -> Vec<u8> {
    assert!(fan < 15, "an array's count fits its marker byte below 15");
    let mut objects: Vec<Vec<u8>> = vec![
        [&[0xd1][..], &ref_to(1), &ref_to(2)].concat(),
        vec![0x51, b'a'],
    ];
    objects.extend((0..levels).map(|i| {
        let mut array = vec![0xa0 | fan];
        for _ in 0..fan {
            array.extend(ref_to(3 + i));
        }
        array
    }));
    objects.push(vec![0x51, b'x']);
    binary_plist(&objects)
}

/// `objects`, the first the root, as a binary plist whose references and
/// offsets are 4 bytes wide.
fn binary_plist(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = b"bplist00".to_vec();
    let mut offsets = Vec::new();
    for object in objects {
        offsets.extend(ref_to(bytes.len()));
        bytes.extend(object);
    }
    let table = bytes.len();
    bytes.extend(offsets);
    bytes.extend([0; 6]);
    bytes.extend([4, 4]);
    bytes.extend(u64::try_from(objects.len()).unwrap().to_be_bytes());
    bytes.extend(0u64.to_be_bytes());
    bytes.extend(u64::try_from(table).unwrap().to_be_bytes());
    bytes
}
