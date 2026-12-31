//! Directory-tree backend for the `directory` subcommand.
//!
//! A directory is not a byte-oriented [`Format`](crate::format::Format) -- it has
//! no single stream to parse or serialize. Instead it plugs into the same
//! format-agnostic [`reconcile`](crate::reconcile) engine by modeling the tree as
//! a [`Node`]: a **directory is a `Map`**, a **file or symlink is a `Leaf`**
//! ([`FsLeaf`]). The engine's prune-on-unchanged, empty-collapse, and
//! user-edit-preservation semantics then apply to files exactly as they do to
//! config keys.
//!
//! This module owns the I/O boundary: [`read_tree`] walks a directory into a
//! `Node<FsLeaf>`, and [`apply_tree`] writes the reconciled tree back by
//! applying the *minimal* set of filesystem operations -- it never rewrites an
//! unchanged file, so app-owned files keep their inode and mtime. Each file write
//! is individually atomic (temp-in-same-dir + fsync + rename); the whole
//! multi-file apply is best-effort, not one transaction (a partial apply is
//! completed by a re-run, which is idempotent).

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Read as _};
use std::os::unix::fs::{chown, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use indexmap::IndexMap;
// `Digest as _` brings the trait's methods into scope without binding the name,
// which the `Digest` type alias below uses.
use sha2::{Digest as _, Sha256};

use crate::error::Error;
use crate::format::ComparedTarget;
use crate::mode::{mode_of, SPECIAL_BITS};
use crate::render::write_separated;
use crate::value::{Leaf, Node};
use crate::write::TEMP_PREFIX;

mod checked_dir;

use checked_dir::CheckedDir;

/// The SHA-256 of a file's contents or of an extended attribute's value.
type Digest = [u8; 32];

/// The first digits of `digest`, which tell two values apart in `--diff`.
fn digest_prefix(digest: &Digest) -> String {
    digest[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A file's or directory's tracked metadata: a filesystem-agnostic map of
/// `attribute name -> raw value` (see [`FsLeaf`] for the well-known keys). A
/// newtype (rather than a bare `BTreeMap` alias) so it can carry attribute logic
/// like its [`Display`](std::fmt::Display) summary; it `Deref`s to the map for the
/// usual `insert`/`get`/`iter`.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub(crate) struct FsAttrs(BTreeMap<String, Vec<u8>>);

impl std::ops::Deref for FsAttrs {
    type Target = BTreeMap<String, Vec<u8>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for FsAttrs {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl FromIterator<(String, Vec<u8>)> for FsAttrs {
    fn from_iter<I: IntoIterator<Item = (String, Vec<u8>)>>(iter: I) -> Self {
        FsAttrs(iter.into_iter().collect())
    }
}

/// The `mode, uid:gid[, xattr[...]]` summary for `--diff`. Used for a file leaf
/// and for a directory's own metadata.
impl fmt::Display for FsAttrs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mode = self
            .get("mode")
            .and_then(|b| std::str::from_utf8(b).ok())
            .and_then(|s| u32::from_str_radix(s, 8).ok());
        match mode {
            Some(m) => write!(f, "{:04o}", m & 0o7777)?,
            None => f.write_str("?")?,
        }
        let num = |k: &str| {
            self.get(k)
                .map_or(Cow::Borrowed("?"), |b| String::from_utf8_lossy(b))
        };
        write!(f, ", {}:{}", num("uid"), num("gid"))?;

        // A digest stands in for the value, which may be binary or large. SHA-256,
        // not a std `Hasher`: `--diff` must be byte-stable across toolchains.
        let mut xattrs = self
            .iter()
            .filter_map(|(k, v)| k.strip_prefix("xattr:").map(|name| (name, v)))
            .peekable();
        if xattrs.peek().is_none() {
            return Ok(());
        }
        f.write_str(", xattr[")?;
        write_separated(f, xattrs, ", ", |(name, value)| {
            format!("{name}={}", digest_prefix(&Sha256::digest(value).into()))
        })?;
        f.write_str("]")
    }
}

/// Maximum directory nesting depth read (refused beyond, to avoid a stack overflow
/// on a pathologically deep tree). The apply/remove walks are bounded by the read
/// tree, so limiting the read bounds all recursion.
///
/// 100 is a sanity bound, not a hard technical limit: real config trees nest a
/// handful of levels deep (rarely past ~20), so 100 never trips on legitimate
/// input, yet it's low enough that the read/apply recursion can't exhaust the
/// stack. It exists to turn a malicious/looping-symlink-free-but-absurd tree into
/// a clean refusal rather than a crash.
const MAX_TREE_DEPTH: usize = 100;

/// Reserved map key under which a directory's own attributes ride, as an ordinary
/// [`FsLeaf::DirectoryAttributes`] leaf. The empty string can never be a real directory
/// entry (`readdir` never yields it), so it can't collide with a managed file --
/// which lets a directory's metadata reconcile through the same engine as its
/// entries, with no per-map side payload on [`Node`].
const DIR_ATTRS_KEY: &str = "";

/// Which extended attributes are managed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, clap::ValueEnum)]
pub enum XattrScope {
    /// Every extended attribute (default). System namespaces may need privilege.
    #[default]
    All,
    /// A conservative allowlist that excludes privileged/system namespaces
    /// (SELinux/SMACK security.*, POSIX ACLs system.*, trusted.*, and macOS system
    /// attributes com.apple.*).
    Safe,
    /// No extended attributes.
    None,
}

/// Which file/directory metadata is reconciled. `owner` (uid/gid) is on by default
/// (`--no-owner` disables it); `xattrs` defaults to [`XattrScope::All`].
#[derive(Clone, Copy, Debug)]
pub struct AttrPolicy {
    pub owner: bool,
    pub xattrs: XattrScope,
}

impl XattrScope {
    /// Whether an extended attribute named `name` is within this scope.
    fn in_scope(self, name: &str) -> bool {
        match self {
            XattrScope::All => true,
            XattrScope::None => false,
            XattrScope::Safe => !["security.", "system.", "trusted.", "com.apple."]
                .iter()
                .any(|prefix| name.starts_with(prefix)),
        }
    }
}

/// The directory format's leaf type: a regular file, a symlink, or a directory's
/// *own* attributes (the reserved-key entry -- see [`DIR_ATTRS_KEY`]). Directories
/// themselves are `Node::Map`, never a leaf.
///
/// File metadata lives in a generic, filesystem-agnostic [`BTreeMap`] of
/// `attribute name -> raw value` rather than a fixed set of fields, so new
/// attribute kinds can be tracked without changing the type. Well-known keys:
/// `mode` (octal permission bits), `uid`, `gid` (decimal), and `xattr:<name>`
/// (an extended attribute's raw value). The map is ordered, so equality, diffing,
/// and rendering are deterministic.
///
/// Symlinks carry no attributes (symlink metadata is niche and not portably settable).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum FsLeaf {
    File(FsFile),
    Symlink {
        target: PathBuf,
    },
    /// A directory's *own* attributes (mode/owner/xattrs), stored under the
    /// reserved [`DIR_ATTRS_KEY`] in the directory's map. Not a filesystem object
    /// itself -- the write path applies it to the containing directory rather than
    /// creating a file for it.
    DirectoryAttributes(FsAttrs),
}

/// A regular file, by where its bytes live rather than the bytes themselves, so a tree
/// costs O(number of files), not O(total bytes).
///
/// Two are equal if they have the same length, attributes and contents, wherever they
/// live. Equality reads nothing, so it can answer for contents only where
/// [`FsFile::compare_with`] has: two readings never compared count as different, and
/// fail a debug build.
#[derive(Clone, Debug)]
pub struct FsFile {
    source: PathBuf,
    len: u64,
    attrs: FsAttrs,
    reading: Reading,
    compared: Option<Compared>,
}

/// One reading of one file from its tree. Another reading of it, in a later pass, is
/// another, so what was found out about this one can't be taken for that one's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Reading(u64);

impl Reading {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Reading(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// How a file's contents compare with those of the reading `with`, and of no other.
#[derive(Clone, Debug)]
struct Compared {
    with: Reading,
    outcome: Comparison,
}

#[derive(Clone, Debug)]
enum Comparison {
    Equal,
    /// They were opened and differ, or the first is no longer the file that was listed.
    /// Only files up to [`CHUNK`], and as long as when they were listed, are digested.
    Differ(Option<Digests>),
    /// Their lengths or attributes differ, so neither was read.
    DifferUnread,
}

/// The digests of two files that differ.
#[derive(Clone, Debug)]
struct Digests {
    own: Digest,
    other: Digest,
}

/// How much of a file is read and compared at a time. Two that differ and are no longer
/// than this are in memory whole when that is found, so their digests cost no reading.
const CHUNK: u64 = 128 * 1024;

/// Which of two compared files could not be read.
#[derive(Debug)]
enum ReadFailure {
    Own(Error),
    Other(Error),
}

impl From<ReadFailure> for Error {
    fn from(failure: ReadFailure) -> Self {
        let (ReadFailure::Own(error) | ReadFailure::Other(error)) = failure;
        error
    }
}

impl FsFile {
    fn new(source: PathBuf, len: u64, attrs: FsAttrs) -> Self {
        FsFile {
            source,
            len,
            attrs,
            reading: Reading::new(),
            compared: None,
        }
    }

    /// Open the file to read it, or find what has taken its place since it was listed.
    fn open(&self) -> Result<Opened, Error> {
        let failed = |e| Error::read(&self.source, e);
        let file = match self.source.open_itself() {
            Err(e) if e.raw_os_error() == Some(libc::ELOOP) => return Ok(Opened::Link),
            opened => opened.map_err(failed)?,
        };
        let now = file.metadata().map_err(failed)?;
        if now.is_dir() {
            return Err(failed(io::ErrorKind::IsADirectory.into()));
        }
        if !now.is_file() {
            return Err(Error::UnsupportedFileType(self.source.clone()));
        }
        Ok(Opened::File(file))
    }

    /// Open a file that must still be the regular file it was when it was listed.
    fn open_regular(&self) -> Result<fs::File, Error> {
        match self.open()? {
            Opened::File(file) => Ok(file),
            Opened::Link => {
                let changed_kind = io::Error::other("no longer a regular file");
                Err(Error::read(&self.source, changed_kind))
            }
        }
    }

    /// Whether the file is still one with the attributes it was listed with.
    fn has_listed_attrs(&self, policy: AttrPolicy) -> Result<bool, Error> {
        let now = fs::symlink_metadata(&self.source).map_err(|e| Error::read(&self.source, e))?;
        Ok(now.is_file() && FsAttrs::read(&self.source, &now, policy)? == self.attrs)
    }

    /// How `self` and `other` compare. `self` must be one this user may read, even where
    /// nothing is read of it.
    fn compare_with(&self, other: &FsFile) -> Result<Compared, ReadFailure> {
        let outcome = if self.len == other.len && self.attrs == other.attrs {
            self.compare_contents(other)?
        } else {
            self.open().map_err(ReadFailure::Own)?;
            Comparison::DifferUnread
        };
        Ok(Compared {
            with: other.reading,
            outcome,
        })
    }

    /// Reads both files up to the first difference, or to their ends, so one that
    /// changed since its length was read is judged by what it holds now.
    fn compare_contents(&self, other: &FsFile) -> Result<Comparison, ReadFailure> {
        let own_opened = self.open().map_err(ReadFailure::Own)?;
        let other_opened = other.open_regular().map_err(ReadFailure::Other)?;
        let Opened::File(own_opened) = own_opened else {
            return Ok(Comparison::Differ(None));
        };
        let mut own_chunks = ChunkReader {
            file: self,
            opened: own_opened,
        };
        let mut other_chunks = ChunkReader {
            file: other,
            opened: other_opened,
        };
        let mut is_first = true;
        loop {
            let own_chunk = own_chunks.next_chunk().map_err(ReadFailure::Own)?;
            let other_chunk = other_chunks.next_chunk().map_err(ReadFailure::Other)?;
            if own_chunk != other_chunk {
                let are_whole = is_first
                    && own_chunk.len() as u64 == self.len
                    && other_chunk.len() as u64 == other.len;
                return Ok(Comparison::Differ(are_whole.then(|| Digests {
                    own: Sha256::digest(own_chunk).into(),
                    other: Sha256::digest(other_chunk).into(),
                })));
            }
            if own_chunk.is_empty() {
                return Ok(Comparison::Equal);
            }
            is_first = false;
        }
    }

    /// What comparing `self` with `other` found.
    fn found_beside(&self, other: &FsFile) -> Option<&Comparison> {
        let compared = self.compared.as_ref()?;
        (compared.with == other.reading).then_some(&compared.outcome)
    }

    /// As `--diff` shows the file, with `contents` to tell it from one that looks alike.
    fn render(&self, contents: Option<&str>) -> String {
        let contents = contents.map_or(String::new(), |contents| format!("{contents}, "));
        format!("file({} bytes, {contents}{})", self.len, self.attrs)
    }
}

impl PartialEq for FsFile {
    fn eq(&self, other: &Self) -> bool {
        if self.reading == other.reading {
            return true;
        }
        if self.len != other.len || self.attrs != other.attrs {
            return false;
        }
        let found = self
            .found_beside(other)
            .or_else(|| other.found_beside(self));
        debug_assert!(found.is_some(), "never compared: {self:?}, {other:?}");
        matches!(found, Some(Comparison::Equal))
    }
}

impl Eq for FsFile {}

/// Leaves the contents out: nothing about them is known of one file alone.
impl Hash for FsFile {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.len.hash(state);
        self.attrs.hash(state);
    }
}

/// What opening a listed file finds.
enum Opened {
    File(fs::File),
    /// A link has taken the file's place.
    Link,
}

/// A file read [`CHUNK`] bytes at a time.
struct ChunkReader<'a> {
    file: &'a FsFile,
    opened: fs::File,
}

impl ChunkReader<'_> {
    /// The next [`CHUNK`] bytes, fewer at the end of the file, and none past it.
    fn next_chunk(&mut self) -> Result<Vec<u8>, Error> {
        let mut chunk = Vec::with_capacity(self.file.len.min(CHUNK) as usize);
        (&mut self.opened)
            .take(CHUNK)
            .read_to_end(&mut chunk)
            .map_err(|e| Error::read(&self.file.source, e))?;
        Ok(chunk)
    }
}

/// `node`'s directory-attributes map, if it is a [`FsLeaf::DirectoryAttributes`]
/// leaf -- pulls a directory's own attributes out of its map's reserved entry.
fn dir_attrs(node: &Node<FsLeaf>) -> Option<&FsAttrs> {
    match node {
        Node::Leaf(FsLeaf::DirectoryAttributes(a)) => Some(a),
        _ => None,
    }
}

/// Compact `--diff` rendering. Never dumps contents (files may be huge or
/// binary): a file shows its length, mode, owner, and extended attributes (each as
/// `name=<value-digest>`); a symlink its target; a directory's own attributes their
/// `dir(...)` summary.
impl fmt::Display for FsLeaf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FsLeaf::File(file) => f.write_str(&file.render(None)),
            FsLeaf::Symlink { target } => write!(f, "-> {}", target.display()),
            FsLeaf::DirectoryAttributes(attrs) => write!(f, "dir({attrs})"),
        }
    }
}

impl Leaf for FsLeaf {
    /// A [`FsLeaf::DirectoryAttributes`] leaf occupies the reserved empty-string
    /// key of its directory's map -- it is that directory's own attributes, not a
    /// real entry.
    fn is_dir_attrs(&self) -> bool {
        matches!(self, FsLeaf::DirectoryAttributes(_))
    }

    /// Two files by the start of their digests, or as holding other contents where they
    /// are too long to have been digested.
    fn told_apart(&self, new: &Self) -> [String; 2] {
        if let (FsLeaf::File(old), FsLeaf::File(new)) = (self, new) {
            if let Some(Comparison::Differ(digests)) = old.found_beside(new) {
                let [old_contents, new_contents] = match digests {
                    Some(Digests { own, other }) => {
                        [own, other].map(|digest| format!("sha256:{}", digest_prefix(digest)))
                    }
                    None => ["contents differ"; 2].map(String::from),
                };
                return [
                    old.render(Some(&old_contents)),
                    new.render(Some(&new_contents)),
                ];
            }
        }
        [self.to_string(), new.to_string()]
    }
}

/// Recursively read the directory at `path` into a `Node<FsLeaf>`.
///
/// - Missing `path` (or a dangling symlink at the root) => `Ok(None)`.
/// - `path` exists but is not a directory => `Err(NotDirectory)`.
/// - A FIFO/socket/device anywhere in the tree => `Err(UnsupportedFileType)`; a
///   non-UTF-8 filename => `Err(NonUtf8Name)`.
///
/// The root follows a symlink (so a symlinked directory works as a target), but
/// symlinks *inside* the tree are never followed -- they become `Symlink` leaves.
/// Entries are read in sorted filename order so the tree, and thus `--diff`
/// output, is deterministic.
pub fn read_tree(
    path: &Path,
    manage_root: bool,
    policy: AttrPolicy,
) -> Result<Option<Node<FsLeaf>>, Error> {
    read_root(path, manage_root, policy, Managed::All)
}

/// Read TARGET like [`read_tree`], given the entries DESIRED or BASE has too (`managed`,
/// relative to `path`, from [`entry_paths`]). Every other entry is the app's: the
/// reconcile passes it through untouched, so extended attributes of it that this user
/// can't read don't stop the run, as a managed entry's do.
pub fn read_target_tree(
    path: &Path,
    manage_root: bool,
    policy: AttrPolicy,
    managed: &HashSet<PathBuf>,
) -> Result<Option<Node<FsLeaf>>, Error> {
    read_root(
        path,
        manage_root,
        policy,
        Managed::Only {
            root: path,
            entries: managed,
        },
    )
}

/// Every entry of `tree`, a tree as [`read_tree`] read it, as paths relative to
/// its root.
pub fn entry_paths(tree: &Node<FsLeaf>) -> Result<HashSet<PathBuf>, Error> {
    fn walk(tree: &FsTree<'_>, prefix: &Path, paths: &mut HashSet<PathBuf>) {
        let FsTree::Dir { entries, .. } = tree else {
            return;
        };
        for (name, entry) in entries {
            let path = prefix.join(name);
            walk(entry, &path, paths);
            paths.insert(path);
        }
    }
    let mut paths = HashSet::new();
    walk(&parse(tree)?, Path::new(""), &mut paths);
    Ok(paths)
}

/// Which entries of a tree are managed; the rest are only the app's.
#[derive(Clone, Copy)]
enum Managed<'a> {
    All,
    /// Only those at `entries`, relative to `root`.
    Only {
        root: &'a Path,
        entries: &'a HashSet<PathBuf>,
    },
}

impl Managed<'_> {
    fn holds(self, path: &Path) -> bool {
        match self {
            Managed::All => true,
            Managed::Only { root, entries } => path
                .strip_prefix(root)
                .is_ok_and(|relative| relative == Path::new("") || entries.contains(relative)),
        }
    }

    /// The attributes of the entry at `path`. The app's own passes through untouched, so
    /// extended attributes it doesn't let this user read don't matter.
    fn attrs(self, path: &Path, meta: &fs::Metadata, policy: AttrPolicy) -> Result<FsAttrs, Error> {
        match FsAttrs::read(path, meta, policy) {
            Err(Error::ReadXattrs { .. }) if !self.holds(path) => {
                let xattrs = XattrScope::None;
                FsAttrs::read(path, meta, AttrPolicy { xattrs, ..policy })
            }
            Err(unreadable_attrs) => match path.open_itself() {
                // An entry this user may not open either is refused for that.
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(Error::read(path, e)),
                _ => Err(unreadable_attrs),
            },
            attrs => attrs,
        }
    }
}

fn read_root(
    path: &Path,
    manage_root: bool,
    policy: AttrPolicy,
    managed: Managed,
) -> Result<Option<Node<FsLeaf>>, Error> {
    match fs::metadata(path) {
        Ok(m) if m.is_dir() => {
            // The root directory's *own* attributes are reconciled only with
            // `--manage-root`; by default it gets empty metadata (its contents and
            // nested directories are always reconciled). Not managing the root
            // means config-graft never chmod/chown's the directory you point it at.
            let meta = if manage_root {
                managed.attrs(path, &m, policy)?
            } else {
                FsAttrs::default()
            };
            Ok(Some(read_dir(path, meta, policy, managed, 0)?))
        }
        Ok(_) => Err(Error::NotDirectory(path.to_path_buf())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::read(path, e)),
    }
}

/// What DESIRED and BASE hold at one path of TARGET, where they hold anything.
#[derive(Clone, Copy)]
pub struct Counterparts<'a> {
    pub desired: Option<&'a Node<FsLeaf>>,
    pub base: Option<&'a Node<FsLeaf>>,
}

impl<'a> Counterparts<'a> {
    /// Those of the entry `name`, one level down.
    fn of_entry(self, name: &str) -> Self {
        let entry = |tree: Option<&'a Node<FsLeaf>>| tree?.as_map()?.get(name);
        Counterparts {
            desired: entry(self.desired),
            base: entry(self.base),
        }
    }
}

/// Compare each file of `target` with its counterpart: DESIRED's at its path or, where
/// that has nothing there, BASE's. Each pair is read once, and one that length or
/// attributes already tell apart not at all. A file of `target` either has an entry for
/// must be one this user may read, even where nothing is read of it.
pub fn compare(
    target: Node<FsLeaf>,
    counterparts: Counterparts<'_>,
    policy: AttrPolicy,
) -> Result<ComparedTarget<FsLeaf>, Error> {
    let mut comparer = Comparer {
        policy,
        unusable_base: None,
    };
    let target = comparer.compare(target, counterparts)?;
    Ok(ComparedTarget {
        target,
        unusable_base: comparer.unusable_base,
    })
}

/// A walk of [`compare`]. Once a file of BASE can't be read, it goes on as if there were
/// no BASE.
struct Comparer {
    policy: AttrPolicy,
    unusable_base: Option<Error>,
}

impl Comparer {
    fn compare(
        &mut self,
        target: Node<FsLeaf>,
        counterparts: Counterparts<'_>,
    ) -> Result<Node<FsLeaf>, Error> {
        match target {
            Node::Map(entries) => entries
                .into_iter()
                .map(|(name, child)| {
                    let child = self.compare(child, counterparts.of_entry(&name))?;
                    Ok((name, child))
                })
                .collect::<Result<_, _>>()
                .map(Node::Map),
            Node::Leaf(FsLeaf::File(file)) => {
                let compared = self.compare_file(&file, counterparts)?;
                Ok(Node::Leaf(FsLeaf::File(FsFile { compared, ..file })))
            }
            other => Ok(other),
        }
    }

    fn compare_file(
        &mut self,
        file: &FsFile,
        counterparts: Counterparts<'_>,
    ) -> Result<Option<Compared>, Error> {
        let base = counterparts.base.filter(|_| self.unusable_base.is_none());
        match (counterparts.desired, base) {
            (None, None) => Ok(None),
            (Some(Node::Leaf(FsLeaf::File(desired))), _) => Ok(Some(file.compare_with(desired)?)),
            (None, Some(Node::Leaf(FsLeaf::File(base)))) => match file.compare_with(base) {
                Err(ReadFailure::Other(error)) => {
                    self.unusable_base = Some(error);
                    Ok(None)
                }
                compared => {
                    let mut compared = compared?;
                    // One equal to BASE's is deleted, so the app must not have touched it.
                    if matches!(compared.outcome, Comparison::Equal)
                        && !file.has_listed_attrs(self.policy)?
                    {
                        compared.outcome = Comparison::Differ(None);
                    }
                    Ok(Some(compared))
                }
            },
            _ => {
                file.open()?;
                Ok(None)
            }
        }
    }
}

/// Check that this user may read each file of `tree`. Those that `target` was compared
/// with have been read, so they are not opened again.
pub fn check_readable(tree: &Node<FsLeaf>, target: Option<&Node<FsLeaf>>) -> Result<(), Error> {
    match tree {
        Node::Map(entries) => entries.iter().try_for_each(|(name, child)| {
            let target = target.and_then(|target| target.as_map()?.get(name));
            check_readable(child, target)
        }),
        Node::Leaf(FsLeaf::File(file)) => {
            let found = match target {
                Some(Node::Leaf(FsLeaf::File(target))) => target.found_beside(file),
                _ => None,
            };
            match found {
                Some(Comparison::Equal | Comparison::Differ(_)) => Ok(()),
                Some(Comparison::DifferUnread) | None => file.open_regular().map(drop),
            }
        }
        Node::Leaf(_) | Node::Array(_) => Ok(()),
    }
}

/// Give each directory of `result` that TARGET holds too but `result` has no
/// attributes for the ones TARGET has. The prune takes them from a directory DESIRED
/// dropped, and one that stays, for the app's entries in it, keeps what it has: there
/// is nothing to write, so nothing for `--check` and `--diff` to report either.
pub fn keep_attrs_of_staying_dirs(on_disk: &Node<FsLeaf>, result: &mut Node<FsLeaf>) {
    let (Node::Map(wanted), Node::Map(existing)) = (result, on_disk) else {
        return;
    };
    for (name, child) in wanted.iter_mut() {
        if let Some(child_on_disk) = existing.get(name) {
            keep_attrs_of_staying_dirs(child_on_disk, child);
        }
    }
    if let Some(attrs) = existing.get(DIR_ATTRS_KEY) {
        if !wanted.contains_key(DIR_ATTRS_KEY) {
            wanted.shift_insert(0, DIR_ATTRS_KEY.to_string(), attrs.clone());
        }
    }
}

/// Refuse a wanted name that resolves to a TARGET entry under another name.
///
/// Engine keys are exact strings, but a filesystem may store `Foo` and `foo` (or
/// two Unicode normalizations of one name) as one file. A run holding such a pair
/// never converges: it rewrites the file every time, `--check` never comes back
/// clean, and a case-only rename writes the new spelling then prunes the old one,
/// deleting the file it just wrote. So a wanted name TARGET doesn't list is looked
/// up on disk, and if it resolves to an entry listed under another name (same
/// device and inode), the pair is refused. The lookup only reads, and it is exact
/// for whatever the filesystem folds. Two wanted names that are both new can't be
/// looked up before either exists; [`apply_tree`] catches that pair while writing.
pub fn refuse_aliased_names(
    dir: &Path,
    on_disk: &Node<FsLeaf>,
    result: &Node<FsLeaf>,
) -> Result<(), Error> {
    let (Node::Map(wanted), Node::Map(existing)) = (result, on_disk) else {
        return Ok(());
    };
    for (name, child) in wanted.iter().filter(|(name, _)| *name != DIR_ATTRS_KEY) {
        match existing.get(name) {
            Some(child_on_disk) => refuse_aliased_names(&dir.join(name), child_on_disk, child)?,
            None => {
                if let Some(alias) = on_disk_alias(dir, name)? {
                    return Err(name_collision(dir, alias, name.clone()));
                }
            }
        }
    }
    Ok(())
}

/// Refuse a wanted file or symlink that would replace a TARGET directory holding
/// entries never under management (absent from BASE): deleting the directory
/// would destroy app-created content, which the preservation guarantee protects.
/// Runs before anything is written, so the refusal leaves TARGET as it was and
/// `--check` reports it.
pub fn refuse_replacing_app_dirs(
    dir: &Path,
    on_disk: &Node<FsLeaf>,
    result: &Node<FsLeaf>,
    base: Option<&Node<FsLeaf>>,
) -> Result<(), Error> {
    let (Node::Map(wanted), Node::Map(existing)) = (result, on_disk) else {
        return Ok(());
    };
    for (name, child) in wanted.iter().filter(|(name, _)| *name != DIR_ATTRS_KEY) {
        let Some(child_on_disk) = existing.get(name) else {
            continue;
        };
        let path = dir.join(name);
        let base_child = base.and_then(Node::as_map).and_then(|m| m.get(name));
        if child_on_disk.is_map() && !child.is_map() {
            if holds_unmanaged(child_on_disk, base_child) {
                return Err(Error::AppDirWouldBeDeleted(path));
            }
            continue;
        }
        refuse_replacing_app_dirs(&path, child_on_disk, child, base_child)?;
    }
    Ok(())
}

/// Whether `on_disk` holds a leaf that `base` has nothing at -- content never
/// under management. A directory's own attributes are a leaf under the reserved
/// key, so an app-created empty subdirectory counts too.
fn holds_unmanaged(on_disk: &Node<FsLeaf>, base: Option<&Node<FsLeaf>>) -> bool {
    match on_disk {
        Node::Map(entries) => entries.iter().any(|(name, child)| {
            holds_unmanaged(child, base.and_then(Node::as_map).and_then(|m| m.get(name)))
        }),
        _ => base.is_none(),
    }
}

fn name_collision(dir: &Path, a: String, b: String) -> Error {
    Error::NameCollision {
        dir: dir.to_path_buf(),
        a,
        b,
    }
}

/// The entry already in `dir` that `name` resolves to on disk under another
/// name, if any: same device and inode, found without writing anything.
fn on_disk_alias(dir: &Path, name: &str) -> Result<Option<String>, Error> {
    let path = dir.join(name);
    let wanted = match fs::symlink_metadata(&path) {
        Ok(meta) => (meta.dev(), meta.ino()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::read(&path, e)),
    };
    for entry in fs::read_dir(dir).map_err(|e| Error::read(dir, e))? {
        let entry = entry.map_err(|e| Error::read(dir, e))?;
        let meta = entry
            .metadata()
            .map_err(|e| Error::read(&entry.path(), e))?;
        if (meta.dev(), meta.ino()) == wanted {
            return Ok(Some(entry.file_name().to_string_lossy().into_owned()));
        }
    }
    Ok(None)
}

/// The entries one apply has created, by device and inode, so a second new name
/// the filesystem resolves to one of them is refused instead of overwriting it.
#[derive(Default)]
struct Created(HashMap<(u64, u64), String>);

impl Created {
    /// Refuse creating `path` if the filesystem already resolves it to an entry
    /// this run created under another name.
    fn refuse_alias(&self, path: &Path) -> Result<(), Error> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::read(path, e)),
        };
        let Some(first) = self.0.get(&(meta.dev(), meta.ino())) else {
            return Ok(());
        };
        Err(name_collision(
            &crate::write::dest_dir(path),
            first.clone(),
            entry_name(path),
        ))
    }

    fn record(&mut self, path: &Path) -> Result<(), Error> {
        let meta = fs::symlink_metadata(path).map_err(|e| Error::read(path, e))?;
        self.0.insert((meta.dev(), meta.ino()), entry_name(path));
        Ok(())
    }
}

/// The last component of a path the walk built from an entry name.
fn entry_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Read a directory's entries (sorted) into a `Map` node carrying `meta` (the
/// directory's own attributes).
fn read_dir(
    dir: &Path,
    meta: FsAttrs,
    policy: AttrPolicy,
    managed: Managed,
    depth: usize,
) -> Result<Node<FsLeaf>, Error> {
    if depth > MAX_TREE_DEPTH {
        return Err(Error::TreeTooDeep(dir.to_path_buf()));
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| Error::read(dir, e))?
        .map(|e| e.map(|e| e.path()).map_err(|e| Error::read(dir, e)))
        .collect::<Result<_, _>>()?;
    paths.sort();

    // Resolve names first, refusing non-UTF-8 and skipping our own temp files.
    let mut children: Vec<(String, PathBuf)> = Vec::with_capacity(paths.len());
    for path in paths {
        match path.file_name().and_then(|n| n.to_str()) {
            // A non-UTF-8 filename can't be a String key and wouldn't round-trip.
            None => return Err(Error::NonUtf8Name(path)),
            // A leftover temp from a crashed run is not a managed entry.
            Some(n) if n.starts_with(TEMP_PREFIX) => continue,
            Some(n) => children.push((n.to_owned(), path)),
        }
    }

    let mut map = IndexMap::with_capacity(children.len() + 1);
    // The directory's own attributes ride first, as the reserved-key leaf, so its
    // `--diff` line sorts just before its entries. Empty `meta` (the root without
    // `--manage-root`) means the directory's attributes are unmanaged -- no entry.
    if !meta.is_empty() {
        map.insert(
            DIR_ATTRS_KEY.to_string(),
            Node::Leaf(FsLeaf::DirectoryAttributes(meta)),
        );
    }
    for (name, path) in children {
        map.insert(name, read_node(&path, policy, managed, depth)?);
    }
    Ok(Node::Map(map))
}

/// Classify one tree entry (not following symlinks).
fn read_node(
    path: &Path,
    policy: AttrPolicy,
    managed: Managed,
    depth: usize,
) -> Result<Node<FsLeaf>, Error> {
    let meta = fs::symlink_metadata(path).map_err(|e| Error::read(path, e))?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(path).map_err(|e| Error::read(path, e))?;
        Ok(Node::Leaf(FsLeaf::Symlink { target }))
    } else if ft.is_dir() {
        // A nested directory carries its own attributes (unlike the root).
        let attrs = managed.attrs(path, &meta, policy)?;
        read_dir(path, attrs, policy, managed, depth + 1)
    } else if ft.is_file() {
        let attrs = managed.attrs(path, &meta, policy)?;
        let file = FsFile::new(path.to_path_buf(), meta.len(), attrs);
        Ok(Node::Leaf(FsLeaf::File(file)))
    } else {
        Err(Error::UnsupportedFileType(path.to_path_buf()))
    }
}

impl FsAttrs {
    /// Collect a file's tracked metadata into the generic attribute map: permission
    /// mode always; owner (uid/gid) when `policy.owner`; and every extended attribute
    /// the OS reports that is within `policy.xattrs`.
    ///
    /// This is an **allowlist**: only these attributes become part of a leaf's
    /// identity. The *dynamic* stat fields -- timestamps (`mtime`/`atime`/`ctime`),
    /// size, inode, link count -- are deliberately never captured, so they can't
    /// trigger a rewrite. That is exactly what keeps an unchanged file untouched
    /// (inode and mtime preserved); a file is identified by its contents plus these
    /// managed attributes, not by when it was last written.
    ///
    /// Reading extended attributes is **filesystem-agnostic**: a filesystem that doesn't
    /// support them simply contributes no `xattr:*` entries.
    fn read(path: &Path, meta: &fs::Metadata, policy: AttrPolicy) -> Result<FsAttrs, Error> {
        let mut attrs = FsAttrs::default();
        attrs.insert(
            "mode".to_string(),
            format!("{:o}", meta.permissions().mode() & 0o7777).into_bytes(),
        );
        if policy.owner {
            attrs.insert("uid".to_string(), meta.uid().to_string().into_bytes());
            attrs.insert("gid".to_string(), meta.gid().to_string().into_bytes());
        }
        if policy.xattrs == XattrScope::None {
            return Ok(attrs);
        }
        let xattrs = path
            .xattrs(|name| {
                name.into_string()
                    .ok()
                    .filter(|n| policy.xattrs.in_scope(n))
            })
            .map_err(|e| Error::read_xattrs(path, e))?;
        for (name, value) in xattrs {
            attrs.insert(format!("xattr:{name}"), value);
        }
        Ok(attrs)
    }
}

/// A tree's typed view, parsed from `Node<FsLeaf>` at the apply boundary and by
/// [`entry_paths`] (see [`parse`]).
///
/// This is the type guard that makes the reserved-key convention safe: a
/// directory's own attributes and its entries are **distinct fields** here, not
/// two kinds of map entry, so there is no way to express "attributes as a named
/// entry" -- and therefore no way for the apply/remove code below to build a
/// filesystem path from a directory's attributes. The reserved key is interpreted
/// in exactly one place ([`parse`]); everything downstream is checked by the type
/// system. Borrows from the `Node`, so it costs no clones.
enum FsTree<'a> {
    Dir {
        /// The directory's own attributes (`--manage-root` / nested dirs), or
        /// `None` when unmanaged (e.g. the root by default).
        attrs: Option<&'a FsAttrs>,
        entries: IndexMap<&'a str, FsTree<'a>>,
    },
    File(&'a FsFile),
    Symlink {
        target: &'a Path,
    },
}

/// Parse a `Node<FsLeaf>` into an [`FsTree`], lifting each directory's reserved-key
/// attributes leaf into the `Dir.attrs` field and dropping it from the entries.
/// This is the single point that interprets [`DIR_ATTRS_KEY`]; a malformed tree (a
/// `DirectoryAttributes` leaf anywhere but the reserved key, or an array node) is
/// rejected here rather than mishandled later.
fn parse(node: &Node<FsLeaf>) -> Result<FsTree<'_>, Error> {
    match node {
        Node::Map(map) => {
            let mut attrs = None;
            let mut entries = IndexMap::with_capacity(map.len());
            for (k, v) in map {
                if k == DIR_ATTRS_KEY {
                    attrs = Some(dir_attrs(v).ok_or(Error::DirectoryTreeInvariant)?);
                } else {
                    entries.insert(k.as_str(), parse(v)?);
                }
            }
            Ok(FsTree::Dir { attrs, entries })
        }
        Node::Leaf(FsLeaf::File(file)) => Ok(FsTree::File(file)),
        Node::Leaf(FsLeaf::Symlink { target }) => Ok(FsTree::Symlink { target }),
        // A DirectoryAttributes leaf outside the reserved key, or an array, is malformed.
        Node::Leaf(FsLeaf::DirectoryAttributes(_)) | Node::Array(_) => {
            Err(Error::DirectoryTreeInvariant)
        }
    }
}

/// Apply the reconciled tree `want` under `root`, given `cur` (the tree as it was
/// read from disk). Computes the minimal diff and touches only what changed:
/// creates/updates changed files and directories top-down, then prunes dropped
/// entries bottom-up. Returns whether anything on disk changed.
///
/// `want` is always a `Map` (the reconcile result of directory trees, which have
/// a directory root). Each file write is atomic; cross-file atomicity is
/// best-effort (see the module docs).
pub fn apply_tree(
    root: &Path,
    cur: Option<&Node<FsLeaf>>,
    want: &Node<FsLeaf>,
    policy: AttrPolicy,
) -> Result<bool, Error> {
    root.ensure_root()?;
    // Parse the sentinel representation into the type-guarded `FsTree` once, here at
    // the boundary; the apply walk below can no longer confuse a directory's
    // attributes with an entry.
    let want = parse(want)?;
    let cur = cur.map(parse).transpose()?;
    let mut walk = Walk {
        root,
        policy,
        created: Created::default(),
    };
    apply_dir(root, cur.as_ref(), &want, &mut walk)
}

/// What one apply carries along its walk of TARGET.
struct Walk<'a> {
    root: &'a Path,
    policy: AttrPolicy,
    created: Created,
}

/// Write access to one directory's entries for the length of its walk.
///
/// Creating, renaming over or unlinking an entry needs write permission on the
/// directory itself, which a managed directory whose desired mode drops owner-write
/// (`0o555`, typical of a Nix store `source`) stops granting once an apply has set
/// that mode, and so does setting one of its xattrs. [`EntryAccess::lift`] lifts
/// owner-write only when the walk is about to change an entry or the directory's
/// own attributes, so a directory that stays the same is never chmodded;
/// [`EntryAccess::restore`] puts the mode back once the entries are settled. An
/// access dropped with owner-write still lifted (an error mid-walk) puts the mode
/// back best-effort. An unmanaged directory (the root without `--manage-root`) is
/// never chmodded. Every create, replace or unlink of an entry, and every change
/// to a directory's own attributes, goes through the [`CheckedDir`] of a `lift`.
struct EntryAccess<'a> {
    dir: &'a Path,
    root: &'a Path,
    state: AccessState,
}

enum AccessState {
    /// The directory's mode has not been looked at yet.
    Unchecked,
    /// Unmanaged, already writable, not ours to chmod, or settled.
    NothingToRestore,
    /// Owner-write was lifted from this mode.
    Lifted(u32),
}

impl<'a> EntryAccess<'a> {
    /// Access to a managed directory, whose mode may be lifted.
    fn managed(dir: &'a Path, root: &'a Path) -> Self {
        EntryAccess {
            dir,
            root,
            state: AccessState::Unchecked,
        }
    }

    /// Access to a directory config-graft must never chmod.
    fn unmanaged(dir: &'a Path, root: &'a Path) -> Self {
        EntryAccess {
            dir,
            root,
            state: AccessState::NothingToRestore,
        }
    }

    /// Check that the directory still is one.
    fn check(&self) -> Result<CheckedDir<'a>, Error> {
        CheckedDir::new(self.dir, self.root)
    }

    /// Check that the directory still is one, for one change, and make its entries
    /// writable, lifting owner-write if its mode lacks it. Only the first call looks
    /// at the mode. A directory the caller may not chmod (another user's) is left as
    /// it is, so its group or other bits still decide, as they did before any lift.
    fn lift(&mut self) -> Result<CheckedDir<'a>, Error> {
        let checked = self.check()?;
        let AccessState::Unchecked = self.state else {
            return Ok(checked);
        };
        self.state = AccessState::NothingToRestore;
        let mode = fs::metadata(self.dir)
            .map_err(|e| Error::read(self.dir, e))?
            .permissions()
            .mode()
            & 0o7777;
        if mode & 0o200 != 0 {
            return Ok(checked);
        }
        match fs::set_permissions(self.dir, fs::Permissions::from_mode(mode | 0o200)) {
            Ok(()) => self.state = AccessState::Lifted(mode),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {}
            Err(e) => return Err(Error::write(self.dir, e)),
        }
        Ok(checked)
    }

    /// Put back the mode [`EntryAccess::lift`] lifted owner-write from, if it did,
    /// refusing a special bit the system did not keep: lifting owner-write already
    /// drops setgid from a directory whose group the caller is not in.
    fn restore(&mut self) -> Result<(), Error> {
        self.restore_with(chmod)
    }

    /// [`EntryAccess::restore`], setting the mode with `chmod`: a stand-in can drop
    /// a special bit, which only a non-member group makes chmod(2) do.
    fn restore_with(
        &mut self,
        chmod: impl FnOnce(&Path, u32) -> io::Result<u32>,
    ) -> Result<(), Error> {
        if let AccessState::Lifted(mode) =
            std::mem::replace(&mut self.state, AccessState::NothingToRestore)
        {
            self.check()?;
            let kept = chmod(self.dir, mode).map_err(|e| Error::write(self.dir, e))?;
            refuse_dropped_special_bits(self.dir, mode, kept)?;
        }
        Ok(())
    }

    /// Forget a lifted mode without putting it back: the directory's final mode
    /// has been applied, or the directory is gone.
    fn dismiss(&mut self) {
        self.state = AccessState::NothingToRestore;
    }
}

impl Drop for EntryAccess<'_> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Reconcile one directory: create/update every `want` child, remove every `cur`
/// child that `want` dropped, then apply the directory's own attributes. `want` and
/// `cur` are [`FsTree::Dir`]s, so their `entries` cannot contain a directory's
/// attributes -- the create/remove loops build paths only from real entry names.
fn apply_dir(
    dir: &Path,
    cur: Option<&FsTree>,
    want: &FsTree,
    walk: &mut Walk<'_>,
) -> Result<bool, Error> {
    let (want_attrs, want_entries) = match want {
        FsTree::Dir { attrs, entries } => (*attrs, entries),
        _ => return Err(Error::DirectoryTreeInvariant),
    };
    let cur_dir = match cur {
        Some(FsTree::Dir { attrs, entries }) => Some((*attrs, entries)),
        _ => None,
    };

    let mut access = match want_attrs {
        None => EntryAccess::unmanaged(dir, walk.root),
        Some(_) => EntryAccess::managed(dir, walk.root),
    };
    let mut changed = false;
    // Create/update this directory's entries, then remove the ones DESIRED dropped.
    for (name, want_child) in want_entries {
        let cur_child = cur_dir.and_then(|(_, e)| e.get(name));
        changed |= apply_node(name, cur_child, want_child, &mut access, walk)?;
    }
    if let Some((_, cur_entries)) = cur_dir {
        for (name, cur_child) in cur_entries {
            if !want_entries.contains_key(name) {
                remove_node(name, cur_child, &mut access)?;
                changed = true;
            }
        }
    }
    // Apply the directory's *own* attributes last, once its contents are in place:
    // a desired mode can drop owner-write (e.g. `0o555`, typical of a Nix store
    // `source`), which would make writing entries *into* the directory fail with
    // EACCES if applied first. Absent attrs (the unmanaged root) are not applied.
    match want_attrs {
        Some(want_attrs) if cur_dir.and_then(|(a, _)| a) != Some(want_attrs) => {
            access.lift()?.apply_attrs(want_attrs, walk.policy)?;
            access.dismiss();
            changed = true;
        }
        _ => access.restore()?,
    }
    // Make this directory's entry changes (renames/creates/unlinks) durable once,
    // after they've all settled (nested directories fsync themselves first). This
    // is best-effort: the renames already landed, so a filesystem that can't fsync
    // a directory (e.g. some network mounts) must not fail an otherwise-good apply.
    if changed {
        let _ = crate::write::fsync_dir(dir);
    }
    Ok(changed)
}

/// Reconcile the entry `name` against its desired node, handling every
/// create/update/type-change case. `parent` is the access to the directory holding
/// it, lifted before anything creates, replaces or removes the entry.
fn apply_node(
    name: &str,
    cur: Option<&FsTree>,
    want: &FsTree,
    parent: &mut EntryAccess<'_>,
    walk: &mut Walk<'_>,
) -> Result<bool, Error> {
    if cur.is_some() {
        return write_node(name, cur, want, parent, walk);
    }
    let path = parent.dir.join(name);
    parent.check()?;
    walk.created.refuse_alias(&path)?;
    let changed = write_node(name, cur, want, parent, walk)?;
    walk.created.record(&path)?;
    Ok(changed)
}

fn write_node(
    name: &str,
    cur: Option<&FsTree>,
    want: &FsTree,
    parent: &mut EntryAccess<'_>,
    walk: &mut Walk<'_>,
) -> Result<bool, Error> {
    match want {
        FsTree::Dir { .. } => {
            let mut changed = false;
            // Ensure the directory exists; its own attributes and contents are then
            // reconciled by `apply_dir`.
            let cur_dir = match cur {
                Some(c @ FsTree::Dir { .. }) => Some(c),
                Some(_) => {
                    parent.lift()?.replace_leaf_with_dir(name)?;
                    changed = true;
                    None
                }
                None => {
                    parent.lift()?.mkdir(name)?;
                    changed = true;
                    None
                }
            };
            changed |= apply_dir(&parent.dir.join(name), cur_dir, want, walk)?;
            Ok(changed)
        }
        FsTree::File(file) => {
            match cur {
                Some(FsTree::File(on_disk)) if on_disk == file => return Ok(false),
                Some(cur @ FsTree::Dir { .. }) => remove_node(name, cur, parent)?,
                _ => {}
            }
            parent.lift()?.write_file(name, file, walk.policy)?;
            Ok(true)
        }
        FsTree::Symlink { target } => {
            match cur {
                Some(FsTree::Symlink { target: ct }) if ct == target => return Ok(false),
                Some(cur @ FsTree::Dir { .. }) => remove_node(name, cur, parent)?,
                _ => {}
            }
            parent.lift()?.write_symlink(name, target)?;
            Ok(true)
        }
    }
}

/// Check that the extended attributes each rewrite of a file has to keep can be read,
/// before anything is written. A file that stays as it is on disk is not looked at.
pub fn check_kept_xattrs_readable(
    path: &Path,
    on_disk: &Node<FsLeaf>,
    result: &Node<FsLeaf>,
    policy: AttrPolicy,
) -> Result<(), Error> {
    match (on_disk, result) {
        (Node::Map(existing), Node::Map(wanted)) => {
            existing.iter().try_for_each(|(name, on_disk)| {
                let Some(result) = wanted.get(name) else {
                    return Ok(());
                };
                check_kept_xattrs_readable(&path.join(name), on_disk, result, policy)
            })
        }
        (Node::Leaf(FsLeaf::File(existing)), Node::Leaf(FsLeaf::File(wanted)))
            if existing != wanted =>
        {
            xattrs_a_rewrite_keeps(path, policy).map(drop)
        }
        _ => Ok(()),
    }
}

/// The extended attributes of `dest` that the file replacing it has to take over: those
/// outside the active scope, which are left exactly as they are (SPEC 5b). Of a symlink
/// they are the link's own, never those of what it points to. A link whose attributes
/// can't be read is replaced without them.
fn xattrs_a_rewrite_keeps(
    dest: &Path,
    policy: AttrPolicy,
) -> Result<Vec<(OsString, Vec<u8>)>, Error> {
    let replaced = match fs::symlink_metadata(dest) {
        Ok(replaced) => replaced,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::read(dest, e)),
    };
    let unmanaged = dest.xattrs(|name| {
        let is_managed = name.to_str().is_some_and(|n| policy.xattrs.in_scope(n));
        (!is_managed).then_some(name)
    });
    match unmanaged {
        Err(_) if replaced.is_symlink() => Ok(Vec::new()),
        unmanaged => unmanaged.map_err(|e| Error::read_xattrs(dest, e)),
    }
}

impl FsAttrs {
    /// Apply these attributes (mode/owner/xattrs) to `path` -- a file or a directory --
    /// honoring `policy`, plus `carried`, out-of-scope xattrs to set as they are.
    ///
    /// Ownership first: chown(2) clears setuid/setgid and, on Linux, strips
    /// `security.capability`. Then extended attributes: the in-scope desired ones are
    /// set, in-scope ones on disk that DESIRED omits are removed so they converge, and
    /// `carried` is set. Mode last: setting an xattr needs write access, which a
    /// read-only mode (`0444`) takes away. Any failure is propagated so the caller
    /// refuses rather than landing a half-attributed entry. Errors name `entry`, the
    /// tree entry `path` stands for: a file's attributes go on its temp file, whose
    /// random name means nothing.
    fn apply(
        &self,
        path: &Path,
        entry: &Path,
        policy: AttrPolicy,
        carried: &[(OsString, Vec<u8>)],
    ) -> Result<(), Error> {
        // Ownership only with `--owner`, and only for a uid/gid that actually differs
        // from what `path` already has -- a fresh temp file is owned by the caller, so
        // a self-owned tree needs no chown (avoiding a gratuitous chown that can EPERM
        // on a non-member group).
        if policy.owner {
            let uid = self.num(entry, "uid", 10)?;
            let gid = self.num(entry, "gid", 10)?;
            let current = fs::metadata(path).map_err(|e| Error::read(entry, e))?;
            let want_uid = uid.filter(|&u| u != current.uid());
            let want_gid = gid.filter(|&g| g != current.gid());
            if want_uid.is_some() || want_gid.is_some() {
                chown(path, want_uid, want_gid).map_err(|e| Error::write(entry, e))?;
            }
        }

        if policy.xattrs != XattrScope::None {
            let desired: HashSet<&str> = self
                .keys()
                .filter_map(|k| k.strip_prefix("xattr:"))
                .collect();
            // Remove in-scope xattrs on disk that DESIRED doesn't declare (out-of-scope
            // ones are left untouched). No-op for a fresh temp file (no xattrs yet).
            let names = path
                .xattr_names()
                .map_err(|e| Error::read_xattrs(entry, e))?;
            for name in names.iter().filter_map(|name| name.to_str()) {
                if policy.xattrs.in_scope(name) && !desired.contains(name) {
                    xattr::remove(path, name).map_err(|e| Error::write(entry, e))?;
                }
            }
            for (key, value) in self.iter() {
                let Some(name) = key.strip_prefix("xattr:") else {
                    continue;
                };
                if policy.xattrs.in_scope(name) {
                    xattr::set(path, name, value).map_err(|e| Error::write(entry, e))?;
                }
            }
        }
        for (name, value) in carried {
            xattr::set(path, name, value).map_err(|e| Error::write(entry, e))?;
        }

        if let Some(mode) = self.num(entry, "mode", 8)? {
            let kept = chmod(path, mode).map_err(|e| Error::write(entry, e))?;
            refuse_dropped_special_bits(entry, mode, kept)?;
        }
        Ok(())
    }

    /// Parse a numeric attribute (`mode` in octal, `uid`/`gid` in decimal) from the
    /// map, if present. These are our own canonical encodings, so a parse failure is
    /// a corrupt/handmade leaf and surfaces as [`Error::InvalidAttribute`].
    fn num(&self, path: &Path, key: &str, radix: u32) -> Result<Option<u32>, Error> {
        match self.get(key) {
            None => Ok(None),
            Some(bytes) => std::str::from_utf8(bytes)
                .ok()
                .and_then(|s| u32::from_str_radix(s, radix).ok())
                .map(Some)
                .ok_or_else(|| Error::InvalidAttribute {
                    path: path.to_path_buf(),
                    key: key.to_string(),
                }),
        }
    }
}

/// Set `mode` on `path` and return the mode the system kept. chmod(2) can leave
/// out a special bit it was asked for, so only a mode holding one is read back.
fn chmod(path: &Path, mode: u32) -> io::Result<u32> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    if mode & SPECIAL_BITS == 0 {
        return Ok(mode);
    }
    fs::metadata(path).map(|metadata| mode_of(&metadata))
}

/// Refuse a mode whose setuid, setgid or sticky bit the system did not keep.
/// chmod(2) drops setgid without an error when the entry's group is one the caller
/// is not in. A file is then never written; a directory, whose mode is set in
/// place, has already lost the bit, and the refusal is what reports it.
/// The byte formats detect the same drop through [`crate::mode`], but write the file
/// and warn: there the mode is carried over from TARGET, not part of what is managed.
fn refuse_dropped_special_bits(entry: &Path, wanted: u32, kept: u32) -> Result<(), Error> {
    if wanted & !kept & SPECIAL_BITS == 0 {
        return Ok(());
    }
    Err(Error::ModeNotKept {
        path: entry.to_path_buf(),
        wanted,
        kept,
    })
}

/// Filesystem operations local to the directory backend, expressed as methods on
/// `Path` so call sites read as `path.xattr_names()`. `Path` is a `std` type, so these
/// hang off a private extension trait rather than an inherent impl; every method is
/// defined and used only within this module.
trait PathExt {
    /// Ensure `self` exists as a directory, creating it (and parents) if missing.
    fn ensure_root(&self) -> Result<(), Error>;
    /// The names of the extended attributes of `self`, a symlink's own included. None on
    /// a filesystem that has no such attributes.
    fn xattr_names(&self) -> io::Result<Vec<OsString>>;
    /// The extended attributes of `self` whose name `wanted` returns, as it returns it.
    fn xattrs<N: AsRef<OsStr>>(
        &self,
        wanted: impl Fn(OsString) -> Option<N>,
    ) -> io::Result<Vec<(N, Vec<u8>)>>;
    /// Open `self` to read it, without following a link or waiting on a FIFO.
    fn open_itself(&self) -> io::Result<fs::File>;
}

/// Whether listing extended attributes failed with `error` because the filesystem has
/// none. macOS's `ENOTSUP` has no `ErrorKind` of its own.
fn means_no_xattrs(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Unsupported || error.raw_os_error() == Some(libc::ENOTSUP)
}

impl PathExt for Path {
    fn ensure_root(&self) -> Result<(), Error> {
        match fs::metadata(self) {
            Ok(m) if m.is_dir() => Ok(()),
            Ok(_) => Err(Error::NotDirectory(self.to_path_buf())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(self).map_err(|e| Error::write(self, e))
            }
            Err(e) => Err(Error::write(self, e)),
        }
    }

    fn xattr_names(&self) -> io::Result<Vec<OsString>> {
        match xattr::list(self) {
            Ok(names) => Ok(names.collect()),
            Err(e) if means_no_xattrs(&e) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn xattrs<N: AsRef<OsStr>>(
        &self,
        wanted: impl Fn(OsString) -> Option<N>,
    ) -> io::Result<Vec<(N, Vec<u8>)>> {
        let mut xattrs = Vec::new();
        for name in self.xattr_names()?.into_iter().filter_map(wanted) {
            // `None` is one removed since it was listed.
            if let Some(value) = xattr::get(self, &name)? {
                xattrs.push((name, value));
            }
        }
        Ok(xattrs)
    }

    fn open_itself(&self) -> io::Result<fs::File> {
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self)
    }
}

/// Remove the entry `name`, read as `node`, bottom-up: a directory's children are
/// removed before the (now-empty) directory itself. Guided by the node as TARGET was
/// read, so it only deletes what we knew was there. A directory that makes way for a
/// file or symlink holds nothing app-created: [`refuse_replacing_app_dirs`] refused that.
fn remove_node(name: &str, node: &FsTree, parent: &mut EntryAccess<'_>) -> Result<(), Error> {
    match node {
        // `entries` holds only real children (the attributes are a separate field),
        // so the recursion builds paths only from actual filenames.
        FsTree::Dir { entries, .. } => {
            let path = parent.dir.join(name);
            let mut access = EntryAccess::managed(&path, parent.root);
            for (child_name, child) in entries {
                remove_node(child_name, child, &mut access)?;
            }
            access.lift()?.remove_leftover_temps();
            parent.lift()?.remove_dir(name)?;
            access.dismiss();
            Ok(())
        }
        FsTree::File(_) | FsTree::Symlink { .. } => parent.lift()?.remove_leaf(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, MetadataExt};

    /// Default policy for tests: manage everything (matches the CLI default).
    const POLICY: AttrPolicy = AttrPolicy {
        owner: true,
        xattrs: XattrScope::All,
    };

    fn attrs(pairs: &[(&str, &str)]) -> FsAttrs {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
            .collect()
    }

    /// A synthetic file leaf (no file on disk) for the render tests.
    fn leaf(source: &str, contents: &str, attrs: FsAttrs) -> FsLeaf {
        let len = contents.len() as u64;
        FsLeaf::File(FsFile::new(PathBuf::from(source), len, attrs))
    }

    /// Materialize a tree on disk from `(relative path, contents, mode)` specs and
    /// read it back into a `Node` (with real `source` paths, so it can be applied).
    fn tree(dir: &Path, specs: &[(&str, &str, u32)]) -> Node<FsLeaf> {
        for (rel, contents, mode) in specs {
            let p = dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, contents).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(*mode)).unwrap();
        }
        read_tree(dir, false, POLICY).unwrap().unwrap()
    }

    /// A run that finds `cur` and wants `want`.
    struct Run<'a> {
        cur: &'a Node<FsLeaf>,
        want: &'a Node<FsLeaf>,
    }

    impl Run<'_> {
        /// `cur`, its files compared with those of `want`.
        fn compared(&self) -> Node<FsLeaf> {
            let counterparts = Counterparts {
                desired: Some(self.want),
                base: None,
            };
            let compared = compare(self.cur.clone(), counterparts, POLICY);
            compared.unwrap().target
        }

        fn is_settled(&self) -> bool {
            self.compared() == *self.want
        }

        fn apply(&self, root: &Path) -> Result<bool, Error> {
            apply_tree(root, Some(&self.compared()), self.want, POLICY)
        }
    }

    fn holds(root: &Path, want: &Node<FsLeaf>) -> bool {
        let cur = &read_tree(root, false, POLICY).unwrap().unwrap();
        Run { cur, want }.is_settled()
    }

    #[test]
    fn render_never_dumps_contents() {
        let owner = || attrs(&[("mode", "755"), ("uid", "501"), ("gid", "20")]);
        assert_eq!(
            leaf("/x", "hello world", owner()).to_string(),
            "file(11 bytes, 0755, 501:20)"
        );
        assert_eq!(
            FsLeaf::Symlink {
                target: PathBuf::from("/etc/foo"),
            }
            .to_string(),
            "-> /etc/foo"
        );
    }

    #[test]
    fn render_pins_the_xattr_value_digest() {
        // The first four bytes of SHA-256("u") and SHA-256(""), from `sha256sum`.
        // SHA-256("u") starts with a byte below 0x10, so it checks the zero-pad.
        let r = leaf(
            "/x",
            "hi",
            attrs(&[
                ("mode", "644"),
                ("uid", "0"),
                ("gid", "0"),
                ("xattr:user.empty", ""),
                ("xattr:user.k", "u"),
            ]),
        )
        .to_string();
        assert_eq!(
            r,
            "file(2 bytes, 0644, 0:0, xattr[user.empty=e3b0c442, user.k=0bfe935e])"
        );
    }

    #[test]
    fn render_distinguishes_xattr_values() {
        let base = |v: &str| {
            attrs(&[
                ("mode", "644"),
                ("uid", "0"),
                ("gid", "0"),
                ("xattr:user.k", v),
            ])
        };
        // A value-only xattr change (same name, same length) must render distinctly.
        assert_ne!(
            leaf("/x", "hi", base("v1")).to_string(),
            leaf("/x", "hi", base("v2")).to_string()
        );
    }

    #[test]
    fn dir_attributes_leaf_renders_dir_summary() {
        let m = FsLeaf::DirectoryAttributes(attrs(&[("mode", "755"), ("uid", "0"), ("gid", "0")]))
            .to_string();
        assert!(m.starts_with("dir(0755"), "{m}");
        // A directory with managed attributes carries a reserved-key attrs leaf;
        // an unmanaged root (empty attrs) carries none.
        let managed = Node::Leaf(FsLeaf::DirectoryAttributes(attrs(&[("mode", "755")])));
        assert!(dir_attrs(&managed).is_some());
        assert!(dir_attrs(&Node::Leaf(FsLeaf::Symlink { target: "x".into() })).is_none());
    }

    #[test]
    fn malformed_node_is_rejected_not_panicked() {
        // A directory tree never contains an array, nor a DirectoryAttributes leaf outside
        // the reserved key. `parse` (the write-path boundary) must reject both as a
        // typed error, not a panic -- after which the `FsTree` type makes them
        // unrepresentable downstream.
        assert!(matches!(
            parse(&Node::Array(vec![])),
            Err(Error::DirectoryTreeInvariant)
        ));
        let stray = Node::Map(
            [(
                "f".to_string(),
                Node::Leaf(FsLeaf::DirectoryAttributes(FsAttrs::default())),
            )]
            .into_iter()
            .collect(),
        );
        assert!(matches!(parse(&stray), Err(Error::DirectoryTreeInvariant)));
    }

    #[test]
    fn invalid_attribute_error_names_the_path() {
        let bad = attrs(&[("mode", "not-octal")]);
        match bad.num(Path::new("/some/file"), "mode", 8) {
            Err(Error::InvalidAttribute { path, key }) => {
                assert_eq!(path, Path::new("/some/file"));
                assert_eq!(key, "mode");
            }
            other => panic!("expected InvalidAttribute, got {other:?}"),
        }
    }

    /// A tree of one file `f`, materialized under `src`, with `attrs` in place of
    /// the attributes it has on disk.
    fn file_with_attrs(src: &Path, attrs: FsAttrs) -> Node<FsLeaf> {
        let mut want = tree(src, &[("f", "x", 0o644)]);
        let Node::Map(entries) = &mut want else {
            unreachable!("a tree's root is a map")
        };
        let Some(Node::Leaf(FsLeaf::File(file))) = entries.get_mut("f") else {
            unreachable!("`f` was written as a file")
        };
        file.attrs = attrs;
        want
    }

    #[test]
    fn attribute_errors_name_the_entry_not_its_temp_file() {
        let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dst.path().join("out");

        let want = file_with_attrs(src.path(), attrs(&[("mode", "not-octal")]));
        match apply_tree(&root, None, &want, POLICY) {
            Err(Error::InvalidAttribute { path, .. }) => assert_eq!(path, root.join("f")),
            other => panic!("expected InvalidAttribute, got {other:?}"),
        }

        if fs::metadata(src.path()).unwrap().uid() == 0 {
            eprintln!("skipping the chown half: running as root, which may chown");
            return;
        }
        let owned_by_root = attrs(&[("mode", "644"), ("uid", "0"), ("gid", "0")]);
        let want = file_with_attrs(src.path(), owned_by_root);
        match apply_tree(&root, None, &want, POLICY) {
            Err(Error::Write { path, .. }) => assert_eq!(path, root.join("f")),
            other => panic!("expected the chown to fail, got {other:?}"),
        }
        assert!(!root.join("f").exists());
    }

    #[test]
    fn a_dropped_special_bit_is_refused_naming_the_entry() {
        let entry = Path::new("/t/g");
        for wanted in [0o4755, 0o2755, 0o1755, 0o6755] {
            assert!(refuse_dropped_special_bits(entry, wanted, wanted).is_ok());
        }
        assert!(refuse_dropped_special_bits(entry, 0o755, 0o2755).is_ok());
        for wanted in [0o4755, 0o2755, 0o1755] {
            assert!(matches!(
                refuse_dropped_special_bits(entry, wanted, 0o755),
                Err(Error::ModeNotKept { path, wanted: w, kept: 0o755 })
                    if path == entry && w == wanted
            ));
        }
        assert_eq!(
            refuse_dropped_special_bits(entry, 0o6755, 0o4755)
                .unwrap_err()
                .to_string(),
            "/t/g: the system kept mode 4755 instead of 6755, dropping setgid, as it \
             does for a group this user is not in; refusing, since this user cannot \
             give it that mode"
        );
        assert_eq!(
            refuse_dropped_special_bits(entry, 0o4755, 0o755)
                .unwrap_err()
                .to_string(),
            "/t/g: the system kept mode 0755 instead of 4755, dropping setuid; refusing, \
             since this user cannot give it that mode"
        );
    }

    #[test]
    fn a_special_bit_dropped_when_a_directory_mode_is_put_back_is_refused() {
        fn drops_setgid(path: &Path, mode: u32) -> io::Result<u32> {
            chmod(path, mode & !0o2000)
        }
        let dir = tempfile::tempdir().unwrap();
        let lifted_from = |mode| EntryAccess {
            dir: dir.path(),
            root: dir.path(),
            state: AccessState::Lifted(mode),
        };

        match lifted_from(0o2755).restore_with(drops_setgid) {
            Err(Error::ModeNotKept { path, wanted, kept }) => {
                assert_eq!((path.as_path(), wanted, kept), (dir.path(), 0o2755, 0o755));
            }
            other => panic!("expected ModeNotKept, got {other:?}"),
        }
        assert!(lifted_from(0o755).restore_with(drops_setgid).is_ok());
        assert!(lifted_from(0o700).restore().is_ok());
        assert_eq!(dir_mode(dir.path()), 0o700);
    }

    #[test]
    fn setgid_the_system_drops_is_refused() {
        let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let probe = dst.path().join("probe");
        fs::write(&probe, "").unwrap();
        // A sandbox may refuse setgid outright (EPERM), which the apply already
        // reports as an error; only a silent drop exercises the read-back.
        let dropped = fs::set_permissions(&probe, fs::Permissions::from_mode(0o2755)).is_ok()
            && fs::metadata(&probe).unwrap().mode() & 0o2000 == 0;
        fs::remove_file(&probe).unwrap();
        if !dropped {
            eprintln!("skipping setgid_the_system_drops_is_refused: setgid is not dropped here");
            return;
        }
        let root = dst.path().join("out");
        let want = file_with_attrs(src.path(), attrs(&[("mode", "2755")]));
        let no_owner = AttrPolicy {
            owner: false,
            xattrs: XattrScope::All,
        };

        match apply_tree(&root, None, &want, no_owner) {
            Err(Error::ModeNotKept { path, .. }) => assert_eq!(path, root.join("f")),
            other => panic!("expected ModeNotKept, got {other:?}"),
        }
        assert!(names_in(&root).is_empty(), "{:?}", names_in(&root));
    }

    #[test]
    fn xattr_in_scope_excludes_system_namespaces() {
        for name in [
            "security.selinux",
            "system.posix_acl_access",
            "trusted.x",
            "com.apple.quarantine",
        ] {
            assert!(!XattrScope::Safe.in_scope(name), "{name}");
            assert!(XattrScope::All.in_scope(name), "{name}");
            assert!(!XattrScope::None.in_scope(name), "{name}");
        }
        assert!(XattrScope::Safe.in_scope("user.foo"));
        assert!(!XattrScope::None.in_scope("user.foo"));
    }

    /// Whether `dir`'s filesystem keeps `lower` and `LOWER` apart, found
    /// independently of the code under test.
    fn keeps_case_apart_here(dir: &Path) -> bool {
        fs::write(dir.join("lower"), "").unwrap();
        let apart = !dir.join("LOWER").exists();
        fs::remove_file(dir.join("lower")).unwrap();
        apart
    }

    fn named_files(names: &[&str]) -> Node<FsLeaf> {
        Node::Map(
            names
                .iter()
                .map(|name| (name.to_string(), Node::Leaf(leaf("/x", "x", attrs(&[])))))
                .collect(),
        )
    }

    #[test]
    fn the_managed_entries_are_named_from_the_root() {
        let src = tempfile::tempdir().unwrap();
        let desired = tree(src.path(), &[("d/managed", "m", 0o644)]);
        let managed = entry_paths(&desired).unwrap();
        let expected = ["d", "d/managed"].map(PathBuf::from);
        assert_eq!(managed, HashSet::from(expected));
        for root in ["/t", "/t/"].map(Path::new) {
            let entries = &managed;
            let managed = Managed::Only { root, entries };
            assert!(managed.holds(Path::new("/t")));
            assert!(managed.holds(Path::new("/t/d/managed")));
            assert!(!managed.holds(Path::new("/t/d/app")));
        }
    }

    #[test]
    fn a_nested_directory_holding_app_content_is_not_replaced_by_a_file() {
        let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dst.path().join("out");
        fs::create_dir_all(root.join("q/p/empty")).unwrap();
        fs::write(root.join("q/p/app.txt"), "app").unwrap();
        let on_disk = read_tree(&root, false, POLICY).unwrap().unwrap();
        let result = tree(src.path(), &[("q/p", "now a file", 0o644)]);
        let refuse =
            |base: Option<&Node<FsLeaf>>| refuse_replacing_app_dirs(&root, &on_disk, &result, base);

        for base in [None, Some(&result)] {
            match refuse(base) {
                Err(Error::AppDirWouldBeDeleted(path)) => assert_eq!(path, root.join("q/p")),
                other => panic!("expected AppDirWouldBeDeleted, got {other:?}"),
            }
        }
        // The app-created empty directory is content of its own: its attributes.
        let mut without_empty = on_disk.clone();
        let Node::Map(q) = &mut without_empty.as_map_mut().unwrap()["q"] else {
            unreachable!()
        };
        let Node::Map(p) = &mut q["p"] else {
            unreachable!()
        };
        p.shift_remove("empty");
        assert!(matches!(
            refuse(Some(&without_empty)),
            Err(Error::AppDirWouldBeDeleted(_))
        ));
        assert!(refuse(Some(&on_disk)).is_ok());
    }

    #[test]
    fn refuse_aliased_names_finds_an_existing_entry_by_identity() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("foo"), "A").unwrap();
        let on_disk = read_tree(dir.path(), false, POLICY).unwrap().unwrap();

        match refuse_aliased_names(dir.path(), &on_disk, &named_files(&["Foo"])) {
            Ok(()) => assert!(keeps_case_apart_here(dir.path())),
            Err(Error::NameCollision { dir: at, a, b }) => {
                assert!(!keeps_case_apart_here(dir.path()));
                assert_eq!(at, dir.path());
                assert_eq!((a.as_str(), b.as_str()), ("foo", "Foo"));
            }
            Err(other) => panic!("expected NameCollision, got {other:?}"),
        }
        // Names that are only in the result, or listed as themselves, are not
        // looked up against each other here.
        let new_pair = named_files(&["foo", "Bar", "bar"]);
        assert!(refuse_aliased_names(dir.path(), &on_disk, &new_pair).is_ok());
    }

    /// `tree`'s node for `rel`, read from its own directory under `src` (named
    /// after `contents`), so two spellings of one name can both be sources.
    fn leaf_for(src: &Path, rel: &str, contents: &str) -> Node<FsLeaf> {
        let read = tree(&src.join(contents), &[(rel, contents, 0o644)]);
        rel.split('/')
            .fold(&read, |node, part| &node.as_map().unwrap()[part])
            .clone()
    }

    fn map(entries: Vec<(&str, Node<FsLeaf>)>) -> Node<FsLeaf> {
        Node::Map(
            entries
                .into_iter()
                .map(|(name, node)| (name.to_string(), node))
                .collect(),
        )
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn new_names_stored_as_one_file_are_refused_while_writing() {
        let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dst.path().join("out");
        let sub = map(vec![
            ("Foo", leaf_for(src.path(), "Foo", "upper")),
            ("foo", leaf_for(src.path(), "foo", "lower")),
        ]);
        let want = map(vec![("sub", sub)]);

        let result = apply_tree(&root, None, &want, POLICY);
        let written = names_in(&root.join("sub"));
        if keeps_case_apart_here(dst.path()) {
            assert!(result.unwrap());
            assert_eq!(written, ["Foo", "foo"]);
            return;
        }
        match result {
            Err(Error::NameCollision { dir: at, a, b }) => {
                assert_eq!(at, root.join("sub"));
                assert_eq!((a.as_str(), b.as_str()), ("Foo", "foo"));
            }
            other => panic!("expected NameCollision, got {other:?}"),
        }
        assert_eq!(written, ["Foo"]);
        assert_eq!(fs::read_to_string(root.join("sub/Foo")).unwrap(), "upper");
    }

    #[test]
    fn new_directory_and_file_stored_as_one_entry_are_refused_while_writing() {
        let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dst.path().join("out");
        let dir_node = map(vec![("x", leaf_for(src.path(), "x", "x"))]);
        let want = map(vec![
            ("Sub", dir_node),
            ("sub", leaf_for(src.path(), "sub", "file")),
        ]);

        let result = apply_tree(&root, None, &want, POLICY);
        if keeps_case_apart_here(dst.path()) {
            assert!(result.unwrap());
            assert_eq!(names_in(&root), ["Sub", "sub"]);
            return;
        }
        assert!(
            matches!(&result, Err(Error::NameCollision { a, b, .. }) if a == "Sub" && b == "sub"),
            "{result:?}"
        );
        assert_eq!(names_in(&root), ["Sub"]);
        assert!(root.join("Sub/x").is_file());
    }

    #[test]
    fn on_disk_alias_finds_the_entry_the_filesystem_resolves_to() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("foo"), "A").unwrap();
        let alias = on_disk_alias(dir.path(), "FOO").unwrap();
        if keeps_case_apart_here(dir.path()) {
            assert_eq!(alias, None);
        } else {
            assert_eq!(alias.as_deref(), Some("foo"));
        }
        assert_eq!(on_disk_alias(dir.path(), "absent").unwrap(), None);
    }

    #[test]
    fn on_disk_alias_reports_a_failed_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let enforced = fs::read_dir(&locked).is_err();
        let alias = on_disk_alias(&locked, "x");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if !enforced {
            eprintln!("skipping on_disk_alias_reports_a_failed_lookup: perms not enforced");
            return;
        }
        assert!(matches!(alias, Err(Error::Read { .. })), "{alias:?}");
    }

    #[test]
    fn fsync_dir_smoke() {
        let dir = tempfile::tempdir().unwrap();
        crate::write::fsync_dir(dir.path()).unwrap();
    }

    #[test]
    fn a_file_is_given_another_group_the_user_belongs_to() {
        let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = dst.path().join("out");
        fs::create_dir(&root).unwrap();
        let probe = root.join("probe");
        fs::write(&probe, "").unwrap();
        let as_created = fs::metadata(&probe).unwrap();
        // A non-root user can chgrp only to a group they are in, and `id -G` can
        // list groups a user namespace leaves unmapped, so each one is tried.
        let other_group = std::process::Command::new("id")
            .arg("-G")
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .and_then(|groups| {
                groups
                    .split_whitespace()
                    .filter_map(|gid| gid.parse::<u32>().ok())
                    .filter(|&gid| gid != as_created.gid())
                    .find(|&gid| chown(&probe, None, Some(gid)).is_ok())
            });
        let xattrs_supported = xattr::set(&probe, "user.cg", b"v").is_ok();
        fs::remove_file(&probe).unwrap();
        let Some(gid) = other_group.filter(|_| xattrs_supported) else {
            eprintln!(
                "skipping a_file_is_given_another_group_the_user_belongs_to: no second \
                 group, or no xattrs"
            );
            return;
        };
        let (uid, gid_text) = (as_created.uid().to_string(), gid.to_string());
        // Read-only and carrying an xattr, so the chgrp, the xattr and the mode
        // all have to land in an order that lets each one through.
        let want = file_with_attrs(
            src.path(),
            attrs(&[
                ("mode", "444"),
                ("uid", &uid),
                ("gid", &gid_text),
                ("xattr:user.cg", "v"),
            ]),
        );

        apply_tree(&root, None, &want, POLICY).unwrap();

        let written = fs::metadata(root.join("f")).unwrap();
        assert_eq!((written.uid(), written.gid()), (as_created.uid(), gid));
        assert_eq!(dir_mode(&root.join("f")), 0o444);
        assert_eq!(
            xattr::get(root.join("f"), "user.cg").unwrap().as_deref(),
            Some(b"v".as_slice())
        );
    }

    #[test]
    fn read_attrs_honors_owner_policy() {
        let src = tempfile::tempdir().unwrap();
        let f = src.path().join("f");
        fs::write(&f, "x").unwrap();
        let meta = fs::metadata(&f).unwrap();

        let without = FsAttrs::read(
            &f,
            &meta,
            AttrPolicy {
                owner: false,
                xattrs: XattrScope::All,
            },
        )
        .unwrap();
        assert!(without.contains_key("mode"));
        assert!(!without.contains_key("uid") && !without.contains_key("gid"));

        let with = FsAttrs::read(&f, &meta, POLICY).unwrap();
        assert!(with.contains_key("uid") && with.contains_key("gid"));
    }

    /// Entries whose extended attributes an ACL keeps this user from listing.
    #[cfg(target_os = "macos")]
    mod unlistable_xattrs {
        use super::*;

        const UNMANAGED: AttrPolicy = AttrPolicy {
            owner: true,
            xattrs: XattrScope::None,
        };

        /// Whether this process may run Apple's `chmod`, which alone sets an ACL. Nix's
        /// build sandbox forbids it.
        fn can_set_acls(test: &str) -> bool {
            match std::process::Command::new("/bin/chmod").output() {
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    eprintln!("skipping {test}: may not run /bin/chmod");
                    false
                }
                ran => ran.is_ok(),
            }
        }

        fn deny_listing(path: &Path) {
            let status = std::process::Command::new("/bin/chmod")
                .args(["+a", "everyone deny readextattr"])
                .arg(path)
                .status()
                .unwrap();
            assert!(status.success());
            assert!(xattr::list(path).is_err(), "the listing is not denied");
        }

        #[test]
        fn refuse_a_rewrite_that_keeps_them() {
            if !can_set_acls("refuse_a_rewrite_that_keeps_them") {
                return;
            }
            let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            fs::write(src.path().join("f"), "newer").unwrap();
            let file = dst.path().join("f");
            fs::write(&file, "old").unwrap();
            xattr::set(&file, "user.keep", b"v").unwrap();
            deny_listing(&file);
            let want = read_tree(src.path(), false, UNMANAGED).unwrap().unwrap();
            let cur = read_tree(dst.path(), false, UNMANAGED).unwrap();

            let refused = apply_tree(dst.path(), cur.as_ref(), &want, UNMANAGED);
            assert!(matches!(refused, Err(Error::ReadXattrs { path, .. }) if path == file));
            assert_eq!(fs::read_to_string(&file).unwrap(), "old");
            assert_eq!(fs::read_dir(dst.path()).unwrap().count(), 1);
        }

        #[test]
        fn are_ignored_on_a_replaced_link() {
            if !can_set_acls("are_ignored_on_a_replaced_link") {
                return;
            }
            let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let link = dst.path().join("f");
            symlink("nowhere", &link).unwrap();
            let status = std::process::Command::new("/bin/chmod")
                .args(["-h", "+a", "everyone deny readextattr"])
                .arg(&link)
                .status();
            assert!(status.unwrap().success());
            assert!(xattr::list(&link).is_err(), "the listing is not denied");
            let want = tree(src.path(), &[("f", "file", 0o644)]);
            let cur = read_tree(dst.path(), false, POLICY).unwrap();

            apply_tree(dst.path(), cur.as_ref(), &want, POLICY).unwrap();
            assert_eq!(fs::read_to_string(&link).unwrap(), "file");
        }

        #[test]
        fn are_ignored_where_unmanaged() {
            if !can_set_acls("are_ignored_where_unmanaged") {
                return;
            }
            let dst = tempfile::tempdir().unwrap();
            fs::create_dir(dst.path().join("d")).unwrap();
            fs::write(dst.path().join("d/f"), "x").unwrap();
            for entry in ["d/f", "d"] {
                deny_listing(&dst.path().join(entry));
            }

            let held = read_tree(dst.path(), false, UNMANAGED).unwrap().unwrap();
            assert!(!apply_tree(dst.path(), Some(&held), &held, UNMANAGED).unwrap());
        }

        /// The path of `denied` in a tree where `managed` and `managed/f` are managed, and
        /// what reading that tree gives.
        fn read_denied(denied: &str) -> (PathBuf, Result<Option<Node<FsLeaf>>, Error>) {
            let dst = tempfile::tempdir().unwrap();
            for dir in ["managed", "app"] {
                fs::create_dir(dst.path().join(dir)).unwrap();
                fs::write(dst.path().join(dir).join("f"), "x").unwrap();
            }
            let path = dst.path().join(denied);
            deny_listing(&path);
            let managed = ["managed", "managed/f"].map(PathBuf::from).into();
            (path, read_target_tree(dst.path(), false, POLICY, &managed))
        }

        #[test]
        fn refuse_a_managed_entry() {
            if !can_set_acls("refuse_a_managed_entry") {
                return;
            }
            for denied in ["managed", "managed/f"] {
                let (denied, read) = read_denied(denied);
                assert!(matches!(read, Err(Error::ReadXattrs { path, .. }) if path == denied));
            }
        }

        #[test]
        fn are_ignored_on_an_app_entry() {
            if !can_set_acls("are_ignored_on_an_app_entry") {
                return;
            }
            for denied in ["app", "app/f"] {
                assert!(read_denied(denied).1.unwrap().is_some(), "{denied}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_non_utf8_xattr_survives_a_rewrite() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b"user.\xff");
        let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(src.path().join("f"), "new").unwrap();
        let file = dst.path().join("f");
        fs::write(&file, "old").unwrap();
        if let Err(e) = xattr::set(&file, name, b"v") {
            // Only Linux allows such a name, so CI's Linux run is where this must run.
            assert!(std::env::var_os("CI").is_none(), "not tested on CI: {e}");
            eprintln!("skipping a_non_utf8_xattr_survives_a_rewrite: {e}");
            return;
        }
        let want = read_tree(src.path(), false, POLICY).unwrap().unwrap();

        apply_tree(dst.path(), None, &want, POLICY).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(xattr::get(&file, name).unwrap().unwrap(), b"v");
    }

    #[test]
    fn only_enotsup_means_no_xattrs() {
        for code in [libc::ENOTSUP, libc::EOPNOTSUPP] {
            assert!(means_no_xattrs(&io::Error::from_raw_os_error(code)));
        }
        for code in [libc::EACCES, libc::EPERM, libc::E2BIG, libc::EIO] {
            assert!(!means_no_xattrs(&io::Error::from_raw_os_error(code)));
        }
    }

    #[test]
    fn directory_xattrs_converge() {
        let src = tempfile::tempdir().unwrap();
        fs::create_dir(src.path().join("d")).unwrap();
        fs::write(src.path().join("d/f.txt"), "x").unwrap();
        if xattr::set(src.path().join("d"), "user.a", b"1").is_err() {
            eprintln!("skipping directory_xattrs_converge: xattrs unsupported here");
            return;
        }
        let want = read_tree(src.path(), false, POLICY).unwrap().unwrap();

        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        apply_tree(&root, None, &want, POLICY).unwrap();
        // An app adds an in-scope xattr the DESIRED tree doesn't have.
        xattr::set(root.join("d"), "user.b", b"2").unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        assert!(!holds(&root, &want)); // drift detected

        Run {
            cur: &cur,
            want: &want,
        }
        .apply(&root)
        .unwrap();
        // The unmanaged xattr is removed, so the tree converges (re-apply no-op).
        assert!(xattr::get(root.join("d"), "user.b").unwrap().is_none());
        assert!(holds(&root, &want));
    }

    #[test]
    fn out_of_scope_xattr_survives_content_rewrite() {
        // Under `--xattrs none` every xattr is out of scope, so config-graft must
        // leave the file's existing xattrs untouched even when it rewrites the
        // contents (a fresh temp + rename must not drop them). `user.*` is settable
        // unprivileged, so this exercises the out-of-scope path portably. A
        // read-only DESIRED mode, as a Nix store file has, must not stop the carry.
        const NONE: AttrPolicy = AttrPolicy {
            owner: true,
            xattrs: XattrScope::None,
        };
        for mode in [0o644, 0o444] {
            let src = tempfile::tempdir().unwrap();
            let new = src.path().join("f.txt");
            fs::write(&new, "new").unwrap();
            fs::set_permissions(&new, fs::Permissions::from_mode(mode)).unwrap();
            let want = read_tree(src.path(), false, NONE).unwrap().unwrap();

            let dst = tempfile::tempdir().unwrap();
            let root = dst.path().join("out");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("f.txt"), "old").unwrap();
            if xattr::set(root.join("f.txt"), "user.keep", b"v").is_err() {
                eprintln!(
                    "skipping out_of_scope_xattr_survives_content_rewrite: xattrs unsupported"
                );
                return;
            }

            // The content differs, so `apply` rewrites the file through a fresh temp.
            apply_tree(&root, None, &want, NONE).unwrap();
            assert_eq!(fs::read_to_string(root.join("f.txt")).unwrap(), "new");
            assert_eq!(dir_mode(&root.join("f.txt")), mode);
            // The out-of-scope xattr rode across the rewrite rather than being dropped.
            assert_eq!(
                xattr::get(root.join("f.txt"), "user.keep")
                    .unwrap()
                    .as_deref(),
                Some(b"v".as_slice()),
                "mode {mode:o}"
            );
        }
    }

    /// A file holding `contents` in a directory of its own, with the attributes `attrs`.
    fn file_on_disk(contents: &[u8], attrs: FsAttrs) -> (tempfile::TempDir, FsFile) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, contents).unwrap();
        let file = FsFile::new(path, contents.len() as u64, attrs);
        (dir, file)
    }

    fn compared_files(file: &FsFile, other: &FsFile) -> FsFile {
        let file = file.clone();
        let compared = Some(file.compare_with(other).unwrap());
        FsFile { compared, ..file }
    }

    #[test]
    fn equality_is_contents_and_attrs_but_not_path() {
        let base = || attrs(&[("mode", "644"), ("uid", "501"), ("gid", "20")]);
        let other_mode = attrs(&[("mode", "755"), ("uid", "501"), ("gid", "20")]);
        let mut with_xattr = base();
        with_xattr.insert("xattr:user.k".to_string(), b"v".to_vec());

        let (_dir, file) = file_on_disk(b"x", base());
        for (contents, attrs, expected) in [
            (b"x", base(), true),
            (b"y", base(), false),
            (b"x", other_mode, false),
            (b"x", with_xattr, false),
        ] {
            let (_dir, other) = file_on_disk(contents, attrs);
            let compared = compared_files(&file, &other);
            assert_eq!(compared == other, expected, "{other:?}");
            assert_eq!(other == compared, expected, "{other:?}");
        }
    }

    #[test]
    fn a_difference_is_found_anywhere() {
        let chunk = usize::try_from(CHUNK).unwrap();
        for len in [1, chunk - 1, chunk, chunk + 1, 2 * chunk, 2 * chunk + 1] {
            let contents = vec![b'x'; len];
            let (_dir, file) = file_on_disk(&contents, attrs(&[]));
            let (_dir, same) = file_on_disk(&contents, attrs(&[]));
            assert_eq!(compared_files(&file, &same), same, "{len}");

            for changed_at in [0, len / 2, len - 1] {
                let mut changed = contents.clone();
                changed[changed_at] = b'y';
                let (_dir, changed) = file_on_disk(&changed, attrs(&[]));
                let compared = compared_files(&file, &changed);
                assert_ne!(compared, changed, "{len}, {changed_at}");
            }
        }
    }

    #[test]
    fn only_a_short_file_is_digested() {
        let chunk = usize::try_from(CHUNK).unwrap();
        for (len, expected) in [(1, true), (chunk, true), (chunk + 1, false)] {
            let (_dir, file) = file_on_disk(&vec![b'x'; len], attrs(&[]));
            let (_dir, other) = file_on_disk(&vec![b'y'; len], attrs(&[]));
            let compared = compared_files(&file, &other);
            let digested = matches!(
                compared.found_beside(&other),
                Some(Comparison::Differ(Some(_)))
            );
            assert_eq!(digested, expected, "{len}");
        }
    }

    #[test]
    fn a_file_resized_since_it_was_listed_differs() {
        let grown = "x".repeat(2 * usize::try_from(CHUNK).unwrap());
        for now in ["", "xx", &grown] {
            let (_dir, file) = file_on_disk(b"x", attrs(&[]));
            let (_dir, other) = file_on_disk(b"x", attrs(&[]));
            fs::write(&file.source, now).unwrap();
            let compared = compared_files(&file, &other);
            assert!(matches!(
                compared.found_beside(&other),
                Some(Comparison::Differ(None))
            ));
        }
    }

    #[test]
    fn a_finding_holds_for_one_reading() {
        let (_dir, file) = file_on_disk(b"x", attrs(&[]));
        let (_dir, other) = file_on_disk(b"x", attrs(&[]));
        let compared = compared_files(&file, &other);
        assert!(compared.found_beside(&other).is_some());

        let read_again = |file: &FsFile| FsFile::new(file.source.clone(), 1, attrs(&[]));
        assert!(compared.found_beside(&read_again(&other)).is_none());
        assert!(read_again(&file).found_beside(&other).is_none());
    }

    /// Of files that hold the same bytes at two paths: only comparing them says so.
    #[test]
    #[cfg_attr(debug_assertions, should_panic(expected = "never compared"))]
    fn two_files_never_compared_are_not_equal() {
        let (_dir, file) = file_on_disk(b"x", attrs(&[]));
        let (_dir, other) = file_on_disk(b"x", attrs(&[]));
        assert_ne!(file, other);
    }

    #[test]
    fn files_known_to_differ_are_not_read() {
        let (_dir, file) = file_on_disk(b"x", attrs(&[("mode", "644")]));
        for (contents, mode) in [("xx", "644"), ("x", "755")] {
            let (dir, other) = file_on_disk(contents.as_bytes(), attrs(&[("mode", mode)]));
            drop(dir);
            let compared = compared_files(&file, &other);
            assert_ne!(compared, other, "{contents}, {mode}");
            assert!(matches!(
                compared.found_beside(&other),
                Some(Comparison::DifferUnread)
            ));
        }
    }

    /// Comparing whole trees, some of whose files can no longer be opened by then.
    mod comparing_trees {
        use super::*;

        /// A file of each kind a run meets, by what DESIRED and BASE have at its path.
        struct Trees {
            target: tempfile::TempDir,
            desired: tempfile::TempDir,
            base: tempfile::TempDir,
        }

        impl Trees {
            fn new() -> Self {
                let [target, desired, base] = [(); 3].map(|()| tempfile::tempdir().unwrap());
                let write = |dir: &tempfile::TempDir, files: &[(&str, &str)]| {
                    for (name, contents) in files {
                        fs::write(dir.path().join(name), contents).unwrap();
                    }
                };
                write(
                    &target,
                    &[("same", "x"), ("resized", "xx"), ("linked", "x")],
                );
                write(&target, &[("dropped", "x"), ("app", "x")]);
                write(&desired, &[("same", "x"), ("resized", "x"), ("new", "x")]);
                symlink("x", desired.path().join("linked")).unwrap();
                write(&base, &[("same", "x"), ("dropped", "x")]);
                Trees {
                    target,
                    desired,
                    base,
                }
            }

            /// What comparing them gives if `change` happens after they are listed.
            fn compare_after(
                &self,
                change: impl FnOnce(),
            ) -> Result<ComparedTarget<FsLeaf>, Error> {
                let [target, desired, base] = [&self.target, &self.desired, &self.base]
                    .map(|dir| read_tree(dir.path(), false, POLICY).unwrap().unwrap());
                change();
                let counterparts = Counterparts {
                    desired: Some(&desired),
                    base: Some(&base),
                };
                let compared = compare(target, counterparts, POLICY)?;
                check_readable(&desired, Some(&compared.target))?;
                Ok(compared)
            }

            fn compare_without(&self, lost: &Path) -> Result<ComparedTarget<FsLeaf>, Error> {
                self.compare_after(|| fs::remove_file(lost).unwrap())
            }
        }

        fn outcome<'a>(target: &'a Node<FsLeaf>, name: &str) -> Option<&'a Comparison> {
            match &target.as_map().unwrap()[name] {
                Node::Leaf(FsLeaf::File(file)) => file.compared.as_ref().map(|c| &c.outcome),
                other => panic!("expected a file, got {other:?}"),
            }
        }

        #[test]
        fn base_stands_in_for_a_missing_desired() {
            let compared = Trees::new().compare_after(|| ()).unwrap();
            assert!(compared.unusable_base.is_none());
            for name in ["same", "dropped"] {
                let outcome = outcome(&compared.target, name);
                assert!(matches!(outcome, Some(Comparison::Equal)), "{name}");
            }
            assert!(outcome(&compared.target, "app").is_none());
        }

        #[test]
        fn base_is_not_read_beside_desired() {
            let trees = Trees::new();
            let compared = trees.compare_without(&trees.base.path().join("same"));
            assert!(compared.unwrap().unusable_base.is_none());
        }

        #[test]
        fn a_dropped_file_the_app_touches_is_kept() {
            let touches: [fn(&Path); 3] = [
                |file| fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap(),
                |file| {
                    if let Err(e) = xattr::set(file, "user.app", b"v") {
                        eprintln!("without an xattr: {e}");
                        fs::write(file, "y").unwrap();
                    }
                },
                |file| {
                    let moved = file.with_file_name("moved");
                    fs::rename(file, &moved).unwrap();
                    symlink(moved, file).unwrap();
                },
            ];
            for (index, touch) in touches.into_iter().enumerate() {
                let trees = Trees::new();
                let dropped = trees.target.path().join("dropped");
                let compared = trees.compare_after(|| touch(&dropped)).unwrap();
                let outcome = outcome(&compared.target, "dropped");
                assert!(matches!(outcome, Some(Comparison::Differ(_))), "{index}");
            }
        }

        fn replace_with_fifo(file: &Path) {
            fs::remove_file(file).unwrap();
            let made = std::process::Command::new("mkfifo").arg(file).status();
            assert!(made.unwrap().success());
        }

        #[test]
        fn a_file_that_becomes_a_fifo_is_refused() {
            for name in ["same", "resized", "dropped"] {
                let trees = Trees::new();
                let fifo = trees.target.path().join(name);
                let refused = trees.compare_after(|| replace_with_fifo(&fifo)).err();
                assert!(matches!(refused, Some(Error::UnsupportedFileType(path)) if path == fifo));
            }
        }

        fn replace_with_link(file: &Path) {
            fs::remove_file(file).unwrap();
            symlink("app", file).unwrap();
        }

        #[test]
        fn a_desired_file_that_becomes_a_link_is_refused() {
            for name in ["same", "resized", "new"] {
                let trees = Trees::new();
                let link = trees.desired.path().join(name);
                let refused = trees.compare_after(|| replace_with_link(&link)).err();
                assert!(matches!(refused, Some(Error::Read { path, .. }) if path == link));
            }
        }

        #[test]
        fn a_base_file_that_becomes_a_link_sets_base_aside() {
            let trees = Trees::new();
            let link = trees.base.path().join("dropped");
            let compared = trees.compare_after(|| replace_with_link(&link)).unwrap();
            assert!(matches!(
                compared.unusable_base,
                Some(Error::Read { path, .. }) if path == link
            ));
        }

        #[test]
        fn a_target_file_that_becomes_a_link_is_rewritten() {
            for name in ["same", "resized"] {
                let trees = Trees::new();
                let link = trees.target.path().join(name);
                let compared = trees.compare_after(|| replace_with_link(&link)).unwrap();
                assert!(matches!(
                    outcome(&compared.target, name),
                    Some(Comparison::Differ(_) | Comparison::DifferUnread)
                ));
            }
        }

        #[test]
        fn a_base_file_that_becomes_a_fifo_sets_base_aside() {
            let trees = Trees::new();
            let fifo = trees.base.path().join("dropped");
            let compared = trees.compare_after(|| replace_with_fifo(&fifo)).unwrap();
            assert!(matches!(
                compared.unusable_base,
                Some(Error::UnsupportedFileType(path)) if path == fifo
            ));
        }

        #[test]
        fn a_lost_managed_file_is_refused() {
            let lost_files: [fn(&Trees) -> PathBuf; 7] = [
                |trees| trees.target.path().join("same"),
                |trees| trees.target.path().join("resized"),
                |trees| trees.target.path().join("linked"),
                |trees| trees.target.path().join("dropped"),
                |trees| trees.desired.path().join("same"),
                |trees| trees.desired.path().join("resized"),
                |trees| trees.desired.path().join("new"),
            ];
            for lost_file in lost_files {
                let trees = Trees::new();
                let lost = lost_file(&trees);
                match trees.compare_without(&lost) {
                    Err(Error::Read { path, .. }) => assert_eq!(path, lost),
                    Err(other) => panic!("{lost:?}: {other}"),
                    Ok(_) => panic!("{lost:?}: not refused"),
                }
            }
        }

        #[test]
        fn a_lost_app_file_is_ignored() {
            let trees = Trees::new();
            let lost = trees.target.path().join("app");
            assert!(trees.compare_without(&lost).is_ok());
        }

        #[test]
        fn a_lost_base_file_sets_base_aside() {
            let trees = Trees::new();
            let lost = trees.base.path().join("dropped");
            let compared = trees.compare_without(&lost).unwrap();
            assert!(matches!(
                compared.unusable_base,
                Some(Error::Read { path, .. }) if path == lost
            ));
        }
    }

    #[test]
    fn read_missing_is_none_non_dir_is_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_tree(&dir.path().join("nope"), false, POLICY)
            .unwrap()
            .is_none());

        let f = dir.path().join("f");
        fs::write(&f, "x").unwrap();
        assert!(matches!(
            read_tree(&f, false, POLICY),
            Err(Error::NotDirectory(_))
        ));
    }

    #[test]
    fn read_then_apply_roundtrips_files_and_symlinks() {
        let src = tempfile::tempdir().unwrap();
        fs::create_dir(src.path().join("sub")).unwrap();
        fs::write(src.path().join("sub/a.txt"), "hi").unwrap();
        let bin = src.path().join("run.sh");
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        symlink("/dangling/target", src.path().join("link")).unwrap();

        let want = read_tree(src.path(), false, POLICY).unwrap().unwrap();

        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        let changed = apply_tree(&root, None, &want, POLICY).unwrap();
        assert!(changed);

        // Re-reading the applied tree yields the same Node (round-trip).
        assert!(holds(&root, &want));
        // Executable bit preserved.
        assert_eq!(
            fs::metadata(root.join("run.sh")).unwrap().mode() & 0o777,
            0o755
        );
        // Symlink not followed.
        assert_eq!(
            fs::read_link(root.join("link")).unwrap(),
            PathBuf::from("/dangling/target")
        );
    }

    /// Directories of TARGET that no longer are one when the run comes to change them.
    mod former_directories {
        use super::*;

        type Files = &'static [(&'static str, &'static str)];

        fn write_tree(dir: &Path, files: Files) -> Node<FsLeaf> {
            let specs: Vec<_> = files.iter().map(|&(name, x)| (name, x, 0o644)).collect();
            tree(dir, &specs)
        }

        /// Puts a link where the directory `former` of `root` was, and returns where that
        /// directory is now.
        fn replace_with_link(root: &Path, former: &Path) -> PathBuf {
            let moved = root.join("moved");
            fs::rename(former, &moved).unwrap();
            symlink(&moved, former).unwrap();
            moved
        }

        /// `dir` and everything below it, with modes and contents.
        fn listing(dir: &Path) -> Vec<(PathBuf, u32, Vec<u8>)> {
            let mode = |path: &Path| fs::symlink_metadata(path).unwrap().mode();
            let mut found = vec![(dir.to_path_buf(), mode(dir), Vec::new())];
            let mut paths: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            paths.sort();
            for path in paths {
                if path.is_dir() {
                    found.extend(listing(&path));
                } else {
                    found.push((path.clone(), mode(&path), fs::read(&path).unwrap()));
                }
            }
            found
        }

        impl Run<'_> {
            /// Asserts that applying to `root` names `former` and changes nothing in it, once
            /// a link to where it is now, a link to an empty directory or a file took its
            /// place.
            fn assert_refused(&self, root: &Path, former: &str, what: &str) {
                let compared = self.compared();
                let (former, moved) = (root.join(former), root.join("moved"));
                let empty = tempfile::tempdir().unwrap();
                let replacements: [&dyn Fn() -> io::Result<()>; 3] = [
                    &|| symlink(&moved, &former),
                    &|| symlink(empty.path(), &former),
                    &|| fs::write(&former, ""),
                ];
                for (index, replace) in replacements.into_iter().enumerate() {
                    fs::rename(&former, &moved).unwrap();
                    replace().unwrap();
                    let held = listing(&moved);
                    match apply_tree(root, Some(&compared), self.want, POLICY) {
                        Err(Error::NotDirectory(path)) => assert_eq!(path, former, "{what}"),
                        other => panic!("{what}, replacement {index}: got {other:?}"),
                    }
                    assert_eq!(listing(&moved), held, "{what}, replacement {index}");
                    fs::remove_file(&former).unwrap();
                    fs::rename(&moved, &former).unwrap();
                }
                assert_eq!(listing(empty.path()).len(), 1, "{what}");
            }
        }

        #[derive(Debug)]
        struct Case {
            on_disk: Files,
            desired: Files,
            former: &'static str,
        }

        impl Case {
            fn assert_refused(&self) {
                let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
                let want = &write_tree(src.path(), self.desired);
                let cur = &write_tree(dst.path(), self.on_disk);
                Run { cur, want }.assert_refused(dst.path(), self.former, &format!("{self:?}"));
            }
        }

        #[test]
        fn are_refused_for_a_removal() {
            let cases = [
                Case {
                    on_disk: &[("s/m", ""), ("s/n", "")],
                    desired: &[],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/u/m", "")],
                    desired: &[],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/u/m", "")],
                    desired: &[],
                    former: "s/u",
                },
                Case {
                    on_disk: &[("s/app", ""), ("s/m", "")],
                    desired: &[("s/app", "")],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/u/app", ""), ("s/u/m", "")],
                    desired: &[("s/u/app", "")],
                    former: "s",
                },
            ];
            cases.iter().for_each(Case::assert_refused);
        }

        #[test]
        fn are_refused_for_a_new_entry() {
            let cases = [
                Case {
                    on_disk: &[("s/a", "")],
                    desired: &[("s/a", ""), ("s/new", "")],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/u/a", "")],
                    desired: &[("s/u/a", ""), ("s/u/new", "")],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/a", "")],
                    desired: &[("s/a", ""), ("s/new/f", "")],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/u/a", "")],
                    desired: &[("s/u/a", ""), ("s/u/new/f", "")],
                    former: "s",
                },
            ];
            cases.iter().for_each(Case::assert_refused);
        }

        #[test]
        fn are_refused_for_a_changed_entry() {
            let cases = [
                Case {
                    on_disk: &[("s/a", "old")],
                    desired: &[("s/a", "newer")],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/u/a", "old")],
                    desired: &[("s/u/a", "newer")],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/u/m", "")],
                    desired: &[("s/u", "")],
                    former: "s",
                },
                Case {
                    on_disk: &[("s/m", "")],
                    desired: &[("s/m/x", "")],
                    former: "s",
                },
            ];
            cases.iter().for_each(Case::assert_refused);
        }

        #[test]
        fn are_refused_for_a_new_symlink() {
            let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            write_tree(src.path(), &[("s/a", "")]);
            symlink("a", src.path().join("s/link")).unwrap();
            let want = &read_tree(src.path(), false, POLICY).unwrap().unwrap();
            let cur = &write_tree(dst.path(), &[("s/a", "")]);
            Run { cur, want }.assert_refused(dst.path(), "s", "a new symlink");
        }

        #[test]
        fn are_refused_for_a_new_mode() {
            for changed in ["s", "s/u"] {
                let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
                write_tree(src.path(), &[("s/u/a", "")]);
                let mode = fs::Permissions::from_mode(0o700);
                fs::set_permissions(src.path().join(changed), mode).unwrap();
                let want = &read_tree(src.path(), false, POLICY).unwrap().unwrap();
                let cur = &write_tree(dst.path(), &[("s/u/a", "")]);
                Run { cur, want }.assert_refused(dst.path(), "s", changed);
            }
        }

        #[test]
        fn are_not_looked_at_when_nothing_in_them_changes() {
            let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let want = write_tree(src.path(), &[("s/a", ""), ("new", "")]);
            let cur = write_tree(dst.path(), &[("s/a", "")]);
            replace_with_link(dst.path(), &dst.path().join("s"));
            let run = Run {
                cur: &cur,
                want: &want,
            };
            assert!(run.apply(dst.path()).unwrap());
        }

        #[test]
        fn are_refused_between_two_changes() {
            let dst = tempfile::tempdir().unwrap();
            write_tree(dst.path(), &[("s/u/m", ""), ("s/u/n", "")]);
            let (former, dir) = (dst.path().join("s"), dst.path().join("s/u"));
            let mut access = EntryAccess::managed(&dir, dst.path());
            access.lift().unwrap().remove_leaf("m").unwrap();
            replace_with_link(dst.path(), &former);
            assert!(matches!(access.lift(), Err(Error::NotDirectory(path)) if path == former));
        }

        #[test]
        fn are_refused_after_a_copy() {
            let dst = tempfile::tempdir().unwrap();
            write_tree(dst.path(), &[("s/a", "")]);
            let (_src, file) = file_on_disk(b"x", attrs(&[]));
            let former = dst.path().join("s");
            let checked = CheckedDir::new(&former, dst.path()).unwrap();
            let copy = checked.stage_file("new", &file).unwrap();
            let moved = replace_with_link(dst.path(), &former);
            let refused = copy.land(POLICY);
            assert!(matches!(refused, Err(Error::NotDirectory(path)) if path == former));
            assert!(!moved.join("new").exists());
        }

        #[test]
        fn are_refused_before_a_mode_is_put_back() {
            let dst = ScratchDir::new();
            write_tree(dst.path(), &[("s/a", "")]);
            let former = dst.path().join("s");
            fs::set_permissions(&former, fs::Permissions::from_mode(0o555)).unwrap();
            let mut access = EntryAccess::managed(&former, dst.path());
            access.lift().unwrap();
            let moved = replace_with_link(dst.path(), &former);
            assert!(matches!(access.restore(), Err(Error::NotDirectory(path)) if path == former));
            assert_eq!(dir_mode(&moved), 0o755);
        }

        #[test]
        fn exclude_a_root_that_is_a_link() {
            let (src, dst) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let want = write_tree(src.path(), &[("s/a", "newer"), ("s/new", "")]);
            let cur = write_tree(dst.path(), &[("s/a", "old"), ("s/m", "")]);
            let links = tempfile::tempdir().unwrap();
            let root = links.path().join("root");
            symlink(dst.path(), &root).unwrap();
            let run = Run {
                cur: &cur,
                want: &want,
            };
            assert!(run.apply(&root).unwrap());
            assert!(holds(dst.path(), &want));
        }
    }

    #[test]
    fn apply_prunes_dropped_leaf_and_collapses_dir() {
        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        let src1 = tempfile::tempdir().unwrap();
        let before = tree(
            src1.path(),
            &[("sub/only.txt", "v", 0o644), ("keep.txt", "k", 0o644)],
        );
        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();

        // want drops sub/only.txt entirely; keep.txt stays.
        let src2 = tempfile::tempdir().unwrap();
        let after = tree(src2.path(), &[("keep.txt", "k", 0o644)]);
        let changed = Run {
            cur: &cur,
            want: &after,
        }
        .apply(&root)
        .unwrap();
        assert!(changed);

        assert!(!root.join("sub").exists());
        assert!(root.join("keep.txt").exists());
    }

    #[test]
    fn readonly_dir_mode_still_writes_its_entries() {
        // A directory whose desired mode drops owner-write (0o555, typical of a Nix
        // store `source`) must still get its entries written: its own attributes are
        // applied *after* its contents, not before (which would EACCES child writes).
        let src = ScratchDir::new();
        fs::create_dir(src.path().join("d")).unwrap();
        fs::write(src.path().join("d/f.txt"), "x").unwrap();
        fs::set_permissions(src.path().join("d"), fs::Permissions::from_mode(0o555)).unwrap();
        let want = read_tree(src.path(), false, POLICY).unwrap().unwrap();

        let dst = ScratchDir::new();
        let root = dst.path().join("out");
        apply_tree(&root, None, &want, POLICY).unwrap();
        assert_eq!(fs::read_to_string(root.join("d/f.txt")).unwrap(), "x");
        assert_eq!(dir_mode(&root.join("d")), 0o555);
    }

    /// A tempdir that gives the directories below it owner-write back before it is
    /// removed, so read-only ones don't outlive a test, even one that panics.
    struct ScratchDir(tempfile::TempDir);

    impl ScratchDir {
        fn new() -> Self {
            ScratchDir(tempfile::tempdir().unwrap())
        }

        fn path(&self) -> &Path {
            self.0.path()
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            for_each_subdir(self.path(), &|d| {
                if let Ok(meta) = fs::metadata(d) {
                    let mode = meta.permissions().mode() | 0o200;
                    let _ = fs::set_permissions(d, fs::Permissions::from_mode(mode));
                }
            });
        }
    }

    /// Call `f` on every directory below `dir`, parents before their children.
    fn for_each_subdir(dir: &Path, f: &dyn Fn(&Path)) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                f(&path);
                for_each_subdir(&path, f);
            }
        }
    }

    /// Materialize `specs` like [`tree`], then drop owner-write from every
    /// directory below `dir` (0o555), as a Nix store `source` has it.
    fn readonly_tree(dir: &Path, specs: &[(&str, &str, u32)]) -> Node<FsLeaf> {
        tree(dir, specs);
        for_each_subdir(dir, &|d| {
            fs::set_permissions(d, fs::Permissions::from_mode(0o555)).unwrap();
        });
        read_tree(dir, false, POLICY).unwrap().unwrap()
    }

    /// Whether a directory without owner-write refuses its owner here. As root it
    /// doesn't, and the read-only tests would pass with or without the fix.
    fn permissions_enforced(test: &str) -> bool {
        let dir = ScratchDir::new();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let enforced = fs::write(dir.path().join("probe"), "").is_err();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        if !enforced {
            eprintln!("skipping {test}: permissions not enforced");
        }
        enforced
    }

    fn ctime(path: &Path) -> (i64, i64) {
        let meta = fs::metadata(path).unwrap();
        (meta.ctime(), meta.ctime_nsec())
    }

    #[test]
    fn readonly_dir_is_updated_on_a_later_apply() {
        if !permissions_enforced("readonly_dir_is_updated_on_a_later_apply") {
            return;
        }
        let (dst, src1, src2) = (ScratchDir::new(), ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        let before = readonly_tree(
            src1.path(),
            &[("sub/f", "one", 0o444), ("sub/dropped", "x", 0o444)],
        );
        let after = readonly_tree(src2.path(), &[("sub/f", "two", 0o444)]);

        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        assert!(Run {
            cur: &cur,
            want: &after
        }
        .apply(&root)
        .unwrap());

        assert_eq!(fs::read_to_string(root.join("sub/f")).unwrap(), "two");
        assert_eq!(dir_mode(&root.join("sub")), 0o555);
        assert!(holds(&root, &after));
    }

    #[test]
    fn readonly_dir_takes_an_xattr_change() {
        if !permissions_enforced("readonly_dir_takes_an_xattr_change") {
            return;
        }
        let readonly_dir_with_xattr = |src: &Path, value: &[u8]| {
            let d = src.join("d");
            fs::create_dir(&d).unwrap();
            fs::write(d.join("f"), "same").unwrap();
            let supported = xattr::set(&d, "user.cg", value).is_ok();
            fs::set_permissions(&d, fs::Permissions::from_mode(0o555)).unwrap();
            supported.then(|| read_tree(src, false, POLICY).unwrap().unwrap())
        };
        let (dst, src1, src2) = (ScratchDir::new(), ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        let before = readonly_dir_with_xattr(src1.path(), b"1");
        let after = readonly_dir_with_xattr(src2.path(), b"2");
        let (Some(before), Some(after)) = (before, after) else {
            eprintln!("skipping readonly_dir_takes_an_xattr_change: xattrs unsupported here");
            return;
        };

        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        assert!(Run {
            cur: &cur,
            want: &after
        }
        .apply(&root)
        .unwrap());

        assert!(holds(&root, &after));
    }

    #[test]
    fn readonly_dir_is_pruned() {
        if !permissions_enforced("readonly_dir_is_pruned") {
            return;
        }
        let (dst, src1, src2) = (ScratchDir::new(), ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        let before = readonly_tree(
            src1.path(),
            &[
                ("keep/k", "k", 0o444),
                ("keep/gone", "g", 0o444),
                ("sub/inner/f", "one", 0o444),
            ],
        );
        let after = readonly_tree(src2.path(), &[("keep/k", "k", 0o444)]);

        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        assert!(Run {
            cur: &cur,
            want: &after
        }
        .apply(&root)
        .unwrap());

        assert!(holds(&root, &after));
    }

    #[test]
    fn readonly_dir_whose_attributes_are_pruned_keeps_its_app_entries() {
        if !permissions_enforced("readonly_dir_whose_attributes_are_pruned_keeps_its_app_entries") {
            return;
        }
        let (dst, src) = (ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        let before = readonly_tree(src.path(), &[("x/f", "managed", 0o444)]);
        apply_tree(&root, None, &before, POLICY).unwrap();
        fs::set_permissions(root.join("x"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(root.join("x/app"), "app").unwrap();
        fs::set_permissions(root.join("x"), fs::Permissions::from_mode(0o555)).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        // What a run makes of DESIRED dropping `x` while the app's file keeps it: the
        // engine prunes `x`'s attributes and `x/f`, and `x` then keeps its attributes.
        let mut want = cur.clone();
        if let Node::Map(entries) = &mut want {
            if let Some(Node::Map(x)) = entries.get_mut("x") {
                x.shift_remove(DIR_ATTRS_KEY);
                x.shift_remove("f");
            }
        }
        keep_attrs_of_staying_dirs(&cur, &mut want);

        assert!(Run {
            cur: &cur,
            want: &want
        }
        .apply(&root)
        .unwrap());

        assert!(!root.join("x/f").exists());
        assert_eq!(fs::read_to_string(root.join("x/app")).unwrap(), "app");
        assert_eq!(dir_mode(&root.join("x")), 0o555);
    }

    #[test]
    fn readonly_dir_is_replaced_by_a_file_or_symlink() {
        if !permissions_enforced("readonly_dir_is_replaced_by_a_file_or_symlink") {
            return;
        }
        let (dst, src1, src2) = (ScratchDir::new(), ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        let before = readonly_tree(
            src1.path(),
            &[("p/inner/f", "one", 0o444), ("s/inner/f", "one", 0o444)],
        );
        symlink("elsewhere", src2.path().join("s")).unwrap();
        let after = tree(src2.path(), &[("p", "now a file", 0o644)]);

        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        assert!(Run {
            cur: &cur,
            want: &after
        }
        .apply(&root)
        .unwrap());

        assert_eq!(fs::read_to_string(root.join("p")).unwrap(), "now a file");
        assert_eq!(
            fs::read_link(root.join("s")).unwrap(),
            Path::new("elsewhere")
        );
    }

    #[test]
    fn readonly_dir_takes_a_mode_change() {
        if !permissions_enforced("readonly_dir_takes_a_mode_change") {
            return;
        }
        let (dst, src1, src2) = (ScratchDir::new(), ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        let before = readonly_tree(src1.path(), &[("d/f", "same", 0o444)]);
        readonly_tree(src2.path(), &[("d/f", "same", 0o444)]);
        fs::set_permissions(src2.path().join("d"), fs::Permissions::from_mode(0o500)).unwrap();
        let after = read_tree(src2.path(), false, POLICY).unwrap().unwrap();

        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        assert!(Run {
            cur: &cur,
            want: &after
        }
        .apply(&root)
        .unwrap());

        assert_eq!(dir_mode(&root.join("d")), 0o500);
    }

    #[test]
    fn readonly_dir_whose_entries_are_unchanged_is_not_chmodded() {
        if !permissions_enforced("readonly_dir_whose_entries_are_unchanged_is_not_chmodded") {
            return;
        }
        let (dst, src1, src2) = (ScratchDir::new(), ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        let before = readonly_tree(
            src1.path(),
            &[("still/f", "same", 0o444), ("moved/g", "one", 0o444)],
        );
        let after = readonly_tree(
            src2.path(),
            &[("still/f", "same", 0o444), ("moved/g", "two", 0o444)],
        );

        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        let still_ctime = ctime(&root.join("still"));
        assert!(Run {
            cur: &cur,
            want: &after
        }
        .apply(&root)
        .unwrap());

        assert_eq!(ctime(&root.join("still")), still_ctime);
    }

    #[test]
    fn unmanaged_readonly_root_is_never_chmodded() {
        if !permissions_enforced("unmanaged_readonly_root_is_never_chmodded") {
            return;
        }
        let (dst, src) = (ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let want = tree(src.path(), &[("f", "x", 0o644)]);
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();

        assert!(Run {
            cur: &cur,
            want: &want
        }
        .apply(&root)
        .is_err());

        assert_eq!(dir_mode(&root), 0o555);
        assert!(!root.join("f").exists());
    }

    #[test]
    fn failed_apply_restores_readonly_dir_mode() {
        if !permissions_enforced("failed_apply_restores_readonly_dir_mode") {
            return;
        }
        let (dst, src1, src2) = (ScratchDir::new(), ScratchDir::new(), ScratchDir::new());
        let root = dst.path().join("out");
        let before = readonly_tree(src1.path(), &[("sub/f", "one", 0o444)]);
        let after = readonly_tree(src2.path(), &[("sub/f", "longer", 0o444)]);
        // The new contents can no longer be read, so the write into `sub` fails
        // after owner-write was lifted for it.
        let unreadable = src2.path().join("sub/f");
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();

        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        let run = Run {
            cur: &cur,
            want: &after,
        };
        match run.apply(&root) {
            Err(Error::Read { path, .. }) => assert_eq!(path, unreadable),
            other => panic!("expected the read of {unreadable:?} to fail, got {other:?}"),
        }

        assert_eq!(fs::read_to_string(root.join("sub/f")).unwrap(), "one");
        assert_eq!(dir_mode(&root.join("sub")), 0o555);
    }

    #[test]
    fn leftover_temp_does_not_block_pruning_its_dir() {
        // A crashed write can leave a `.config-graft-tmp.` file; it's skipped on
        // read, so pruning that directory must still succeed (`remove_dir` would
        // otherwise fail ENOTEMPTY on the invisible temp).
        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        let src1 = tempfile::tempdir().unwrap();
        let before = tree(src1.path(), &[("d/f.txt", "v", 0o644)]);
        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();

        // A leftover temp inside `d` from an interrupted write.
        fs::write(root.join("d").join(".config-graft-tmp.leftover"), "junk").unwrap();

        // Reconcile to an empty tree: `d` is pruned and must be removed cleanly.
        let src2 = tempfile::tempdir().unwrap();
        let after = tree(src2.path(), &[]);
        Run {
            cur: &cur,
            want: &after,
        }
        .apply(&root)
        .unwrap();
        assert!(!root.join("d").exists());
    }

    #[test]
    fn apply_is_idempotent() {
        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        let src = tempfile::tempdir().unwrap();
        let want = tree(src.path(), &[("a.txt", "hello", 0o644)]);
        apply_tree(&root, None, &want, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        // Nothing changed on a second apply: `cur` (source under `root`) equals
        // `want` (source under `src`) by content+mode despite different paths.
        assert!(!Run {
            cur: &cur,
            want: &want
        }
        .apply(&root)
        .unwrap());
    }

    #[test]
    fn apply_handles_file_to_dir_type_change() {
        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        let src1 = tempfile::tempdir().unwrap();
        let before = tree(src1.path(), &[("p", "iamfile", 0o644)]);
        apply_tree(&root, None, &before, POLICY).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();

        let src2 = tempfile::tempdir().unwrap();
        let after = tree(src2.path(), &[("p/inner.txt", "x", 0o644)]);
        Run {
            cur: &cur,
            want: &after,
        }
        .apply(&root)
        .unwrap();

        assert!(root.join("p").is_dir());
        assert_eq!(fs::read_to_string(root.join("p/inner.txt")).unwrap(), "x");
    }

    #[test]
    fn reconciles_extended_attributes() {
        let src = tempfile::tempdir().unwrap();
        let f = src.path().join("f.txt");
        fs::write(&f, "hi").unwrap();
        // Skip gracefully on a filesystem that doesn't support extended attributes.
        if xattr::set(&f, "user.cg_test", b"v1").is_err() {
            eprintln!("skipping reconciles_extended_attributes: xattrs unsupported here");
            return;
        }
        let want = read_tree(src.path(), false, POLICY).unwrap().unwrap();

        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        apply_tree(&root, None, &want, POLICY).unwrap();
        assert_eq!(
            xattr::get(root.join("f.txt"), "user.cg_test")
                .unwrap()
                .as_deref(),
            Some(&b"v1"[..])
        );
        // Idempotent: the reapplied tree carries the same attribute, so no rewrite.
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        assert!(!Run {
            cur: &cur,
            want: &want
        }
        .apply(&root)
        .unwrap());
    }

    fn dir_mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn reconciles_directory_mode_and_corrects_drift() {
        let src = tempfile::tempdir().unwrap();
        fs::create_dir(src.path().join("d")).unwrap();
        fs::set_permissions(src.path().join("d"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(src.path().join("d/f.txt"), "x").unwrap();
        let want = read_tree(src.path(), false, POLICY).unwrap().unwrap();

        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        apply_tree(&root, None, &want, POLICY).unwrap();
        assert_eq!(dir_mode(&root.join("d")), 0o700);

        // Drift the applied directory's mode; reconcile must detect and fix it.
        fs::set_permissions(root.join("d"), fs::Permissions::from_mode(0o755)).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap().unwrap();
        assert!(!holds(&root, &want)); // directory-mode drift is part of the identity
        assert!(Run {
            cur: &cur,
            want: &want
        }
        .apply(&root)
        .unwrap());
        assert_eq!(dir_mode(&root.join("d")), 0o700);
    }

    #[test]
    fn root_directory_attributes_are_not_managed_by_default() {
        let src = tempfile::tempdir().unwrap();
        fs::set_permissions(src.path(), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(src.path().join("f.txt"), "x").unwrap();
        let want = read_tree(src.path(), false, POLICY).unwrap().unwrap();

        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let cur = read_tree(&root, false, POLICY).unwrap();
        apply_tree(&root, cur.as_ref(), &want, POLICY).unwrap();
        // The root keeps its own 0700 even though the source root was 0755.
        assert_eq!(dir_mode(&root), 0o700);
    }

    #[test]
    fn manage_root_reconciles_the_root_directory() {
        let src = tempfile::tempdir().unwrap();
        fs::set_permissions(src.path(), fs::Permissions::from_mode(0o750)).unwrap();
        fs::write(src.path().join("f.txt"), "x").unwrap();
        // With manage_root, the source root's own mode is part of the tree.
        let want = read_tree(src.path(), true, POLICY).unwrap().unwrap();

        let dst = tempfile::tempdir().unwrap();
        let root = dst.path().join("out");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let cur = read_tree(&root, true, POLICY).unwrap();
        assert!(apply_tree(&root, cur.as_ref(), &want, POLICY).unwrap());
        // The root is now reconciled to the source root's 0750.
        assert_eq!(dir_mode(&root), 0o750);
    }
}
