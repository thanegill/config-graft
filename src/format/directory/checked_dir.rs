use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use super::{xattrs_a_rewrite_keeps, AttrPolicy, FsAttrs, FsFile};
use crate::error::Error;
use crate::write::TEMP_PREFIX;

/// A directory of TARGET that was just found to still be one. Whatever the apply writes
/// or removes goes through one, and each is good for one change.
pub(super) struct CheckedDir<'a> {
    path: &'a Path,
    root: &'a Path,
}

/// A file copied into its directory, not yet under its name.
pub(super) struct StagedFile<'a> {
    dir: &'a Path,
    root: &'a Path,
    file: &'a FsFile,
    dest: PathBuf,
    copy: NamedTempFile,
}

impl<'a> CheckedDir<'a> {
    /// Refuses the first directory from below `root` down to `path` that no longer is
    /// one. The root itself may be a link to a directory.
    pub(super) fn new(path: &'a Path, root: &'a Path) -> Result<Self, Error> {
        let levels: Vec<_> = path
            .ancestors()
            .take_while(|level| *level != root)
            .collect();
        for level in levels.into_iter().rev() {
            let now = fs::symlink_metadata(level).map_err(|e| Error::read(level, e))?;
            if !now.is_dir() {
                return Err(Error::NotDirectory(level.to_path_buf()));
            }
        }
        Ok(CheckedDir { path, root })
    }

    /// Atomically write `file` as the entry `name`.
    pub(super) fn write_file(
        self,
        name: &str,
        file: &'a FsFile,
        policy: AttrPolicy,
    ) -> Result<(), Error> {
        self.stage_file(name, file)?.land(policy)
    }

    /// Copy `file` to a temp file, streaming its bytes from its source (never buffering
    /// them), to land as the entry `name`.
    pub(super) fn stage_file(self, name: &str, file: &'a FsFile) -> Result<StagedFile<'a>, Error> {
        let dest = self.path.join(name);
        let mut source = file.open_regular()?;
        let mut copy = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .tempfile_in(self.path)
            .map_err(|e| Error::write(&dest, e))?;
        io::copy(&mut source, copy.as_file_mut()).map_err(|e| Error::write(&dest, e))?;
        copy.as_file()
            .sync_all()
            .map_err(|e| Error::write(&dest, e))?;
        Ok(StagedFile {
            dir: self.path,
            root: self.root,
            file,
            dest,
            copy,
        })
    }

    /// Atomically create/replace the symlink `name`: make it under a temp name, then
    /// rename (which atomically replaces a file/symlink, but not a non-empty directory
    /// -- callers handle that type change separately).
    pub(super) fn write_symlink(self, name: &str, target: &Path) -> Result<(), Error> {
        let dest = &self.path.join(name);
        let link = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .make_in(self.path, |tmp| symlink(target, tmp))
            .map_err(|e| Error::write(dest, e))?;
        link.persist(dest)
            .map_err(|e| Error::write(dest, e.error))?;
        Ok(())
    }

    /// Create the directory `name`, tolerating one that already exists.
    pub(super) fn mkdir(self, name: &str) -> Result<(), Error> {
        let dir = &self.path.join(name);
        match fs::create_dir(dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(Error::write(dir, e)),
            _ => Ok(()),
        }
    }

    /// Put a directory in the place of the file or symlink `name`.
    pub(super) fn replace_leaf_with_dir(self, name: &str) -> Result<(), Error> {
        let leaf = &self.path.join(name);
        fs::remove_file(leaf).map_err(|e| Error::write(leaf, e))?;
        self.mkdir(name)
    }

    /// Give the directory its own attributes.
    pub(super) fn apply_attrs(self, attrs: &FsAttrs, policy: AttrPolicy) -> Result<(), Error> {
        attrs.apply(self.path, self.path, policy, &[])
    }

    /// Remove the file or symlink `name` (the link itself, never its target).
    pub(super) fn remove_leaf(self, name: &str) -> Result<(), Error> {
        let leaf = &self.path.join(name);
        fs::remove_file(leaf).map_err(|e| Error::write(leaf, e))
    }

    /// Remove the empty directory `name`.
    pub(super) fn remove_dir(self, name: &str) -> Result<(), Error> {
        let dir = &self.path.join(name);
        fs::remove_dir(dir).map_err(|e| Error::write(dir, e))
    }

    /// Remove the temp files a crashed write left, which a read skips, so that the
    /// directory can be removed. Best-effort: a file of the app's still blocks that.
    pub(super) fn remove_leftover_temps(self) {
        let Ok(entries) = fs::read_dir(self.path) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|n| n.starts_with(TEMP_PREFIX)) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

impl StagedFile<'_> {
    /// Give the copy its attributes and then its name, so a failure to set any attribute
    /// leaves the entry as it was. The directory is checked again, since a long file takes
    /// a while to copy.
    pub(super) fn land(self, policy: AttrPolicy) -> Result<(), Error> {
        CheckedDir::new(self.dir, self.root)?;
        let dest = &self.dest;
        let carried = xattrs_a_rewrite_keeps(dest, policy)?;
        self.file
            .attrs
            .apply(self.copy.path(), dest, policy, &carried)?;
        self.copy
            .persist(dest)
            .map_err(|e| Error::write(dest, e.error))?;
        Ok(())
    }
}
