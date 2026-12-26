//! The renames of the repository watch, safe beside a command that still runs and swaps
//! directories.
//!
//! On Linux everything goes from an open directory: [`Dir::reach`] opens the way from the git root
//! component by component and follows no symbolic link, and `/proc/self/fd/<n>/<name>` is then a
//! name in that very directory, wherever its path leads by now. A rename never replaces anything
//! (`renameat2` with `RENAME_NOREPLACE`, through `tempfile`: the workspace has no `unsafe` and this
//! crate no other call of it). On macOS and Windows no directory is held: the same checks go by
//! path, and the moment between a check and its rename stays open.
//!
//! A repository of the user's ([`Own`]) that a command moved stays, unless the command also gave it
//! settings that run programs. After a rename the renamed entry is checked again (and put back if
//! it is another one and the user's), then the location from the start, [`ATTEMPTS`] times at most.

use std::fs;
use std::io::{Error, ErrorKind, Result};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use super::BLOCKED_SUFFIX;
use super::own::Own;
use crate::sandbox::git::{GIT_DIR, HEAD};
use crate::sandbox::git_config;

/// How often one location is looked at before the watch gives up on it.
const ATTEMPTS: usize = 5;

/// (old path, new path).
pub(super) type Rename = (PathBuf, PathBuf);

/// Device, inode and birth time. An inode number is used again after its file is gone; where the
/// filesystem keeps no birth time, a new repository can so pass for one of the user's, but only
/// while all its findings are among those the user's had ([`Own::is_unchanged`]).
pub(super) type Id = (u64, u64, Option<SystemTime>);

#[cfg(unix)]
fn id(meta: &fs::Metadata) -> Option<Id> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino(), meta.created().ok()))
}

/// Not known without a call that std does not have.
#[cfg(not(unix))]
fn id(_meta: &fs::Metadata) -> Option<Id> {
    None
}

/// The [`Id`] of what stands at `path` (of a symbolic link itself).
pub(super) fn id_at(path: &Path) -> Option<Id> {
    path.symlink_metadata().ok().as_ref().and_then(id)
}

/// What stands under the new name after a rename.
#[derive(Debug)]
pub(super) struct Hidden {
    pub(super) name: String,
    id: Option<Id>,
    /// Another entry than the one looked at, the user's, and its name could not be given back.
    is_swapped: bool,
}

/// `path` below `root`; `None` when it is not there.
#[cfg(not(windows))]
fn below(path: &Path, root: &Path) -> Option<PathBuf> {
    path.strip_prefix(root).ok().map(Path::to_path_buf)
}

/// The same with or without `\\?\` in front: `canonicalize` adds it, a root may not have it.
#[cfg(windows)]
fn below(path: &Path, root: &Path) -> Option<PathBuf> {
    let parts = crate::permissions::components_under(path, root)?;
    Some(parts.iter().collect())
}

/// A directory: held open on Linux, a path elsewhere.
pub(super) struct Dir {
    /// Where it was found; for the reports.
    path: PathBuf,
    #[cfg(target_os = "linux")]
    open: fs::File,
}

impl Dir {
    /// The directory at `path`; its last component may not be a symbolic link.
    pub(super) fn open(path: &Path) -> Result<Self> {
        Self::open_at(path, path.to_path_buf())
    }

    /// The directory `path` under one of `roots`: no component below the root may be a link.
    pub(super) fn reach(roots: &[PathBuf], path: &Path) -> Result<Self> {
        let (root, rest) = roots
            .iter()
            .filter_map(|root| Some((root, below(path, root)?)))
            .min_by_key(|(root, _)| root.as_os_str().len())
            .ok_or(ErrorKind::NotFound)?;
        let mut dir = Self::open(root)?;
        for part in rest.components() {
            let Component::Normal(name) = part else {
                return Err(ErrorKind::NotFound.into());
            };
            dir = Self::open_at(&dir.here().join(name), dir.path.join(name))?;
        }
        Ok(dir)
    }

    #[cfg(target_os = "linux")]
    fn open_at(from: &Path, path: PathBuf) -> Result<Self> {
        let seen = from.symlink_metadata()?;
        // "/." opens nothing but a directory (a FIFO would block). It follows a link, so what was
        // opened has to be the directory seen under the name: std has no portable O_NOFOLLOW.
        let open = fs::File::open(from.join("."))?;
        if !seen.is_dir() || id(&open.metadata()?) != id(&seen) {
            return Err(ErrorKind::NotADirectory.into());
        }
        Ok(Self { path, open })
    }

    #[cfg(not(target_os = "linux"))]
    fn open_at(from: &Path, path: PathBuf) -> Result<Self> {
        if !from.symlink_metadata()?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        Ok(Self { path })
    }

    /// The path that leads to this directory now.
    #[cfg(target_os = "linux")]
    pub(super) fn here(&self) -> PathBuf {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", self.open.as_raw_fd()))
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn here(&self) -> PathBuf {
        self.path.clone()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn metadata(&self) -> Result<fs::Metadata> {
        self.open.metadata()
    }

    #[cfg(not(target_os = "linux"))]
    pub(super) fn metadata(&self) -> Result<fs::Metadata> {
        self.path.symlink_metadata()
    }

    pub(super) fn id(&self) -> Option<Id> {
        self.metadata().ok().as_ref().and_then(id)
    }

    /// The entries named `HEAD` (any case) that are not directories.
    fn heads(&self) -> Result<Vec<String>> {
        let entries = fs::read_dir(self.here())?.flatten();
        Ok(entries
            .filter(|entry| !entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| crate::names::protected_key(name) == HEAD)
            .collect())
    }

    /// `<name>.naparnik-blocked`, or with `-2`, `-3`, ... when that exists here.
    fn free_name(&self, name: &str) -> String {
        let here = self.here();
        let first = format!("{name}{BLOCKED_SUFFIX}");
        let is_free = |name: &String| here.join(name).symlink_metadata().is_err();
        if is_free(&first) {
            return first;
        }
        (2..)
            .map(|n| format!("{name}{BLOCKED_SUFFIX}-{n}"))
            .find(is_free)
            .unwrap_or(first)
    }

    /// Renames `name`, looked at as `seen`, to a free name. Another entry can have taken the name
    /// since: one of the user's gets it back, and the error says to look again.
    pub(super) fn hide(&self, name: &str, seen: Option<Id>, own: &Own) -> Result<Hidden> {
        let target = self.free_name(name);
        let (old, new) = (self.here().join(name), self.here().join(&target));
        rename_new(&old, &new)?;
        let id = id_at(&new);
        let is_swapped = id != seen && (own.has(id) || own.has_file(self.id(), id));
        if is_swapped && rename_new(&new, &old).is_ok() {
            return Err(ErrorKind::ResourceBusy.into());
        }
        Ok(Hidden {
            name: target,
            id,
            is_swapped,
        })
    }

    /// The paths of a rename here, for the report.
    pub(super) fn shown(&self, old: &str, new: &str) -> Rename {
        (self.path.join(old), self.path.join(new))
    }

    /// Hides every `HEAD` here, also one made again meanwhile.
    fn hide_heads(&self, own: &Own, renamed: &mut Vec<Rename>) -> Result<()> {
        for _ in 0..ATTEMPTS {
            let heads = self.heads()?;
            if heads.is_empty() {
                return Ok(());
            }
            self.hide_each(&heads, own, renamed)?;
        }
        Err(ErrorKind::ResourceBusy.into())
    }

    /// Hides the entries `names`. One that is gone may have another name by now: the caller lists
    /// them again.
    fn hide_each(&self, names: &[String], own: &Own, renamed: &mut Vec<Rename>) -> Result<()> {
        for name in names {
            match self.hide(name, id_at(&self.here().join(name)), own) {
                Ok(hidden) => renamed.push(self.shown(name, &hidden.name)),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Hides every `HEAD` in the directory `hidden` here (nothing to do for a file or link). Its
    /// name can lead to another directory since the rename: that one is left alone.
    fn hide_inside(&self, hidden: &Hidden, own: &Own, renamed: &mut Vec<Rename>) -> Result<()> {
        let path = self.here().join(&hidden.name);
        let meta = path.symlink_metadata()?;
        if hidden.is_swapped || id(&meta) != hidden.id {
            return Err(ErrorKind::ResourceBusy.into());
        }
        if !meta.is_dir() {
            return Ok(());
        }
        let inside = Self::open_at(&path, self.path.join(&hidden.name))?;
        if inside.id() != hidden.id {
            return Err(ErrorKind::ResourceBusy.into());
        }
        inside.hide_heads(own, renamed)
    }
}

/// Renames `from` to `to`, which must not exist.
#[cfg(unix)]
fn rename_new(from: &Path, to: &Path) -> Result<()> {
    let mut path = tempfile::TempPath::try_from_path(from)?;
    // Without this a failed rename would delete `from`.
    path.disable_cleanup(true);
    let error = match path.persist_noclobber(to) {
        Ok(()) => return Ok(()),
        Err(failed) => failed.error,
    };
    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::AlreadyExists) {
        return Err(error);
    }
    rename_over_empty(from, to)
}

/// [`rename_new`] on a filesystem without `RENAME_NOREPLACE` (`tempfile` then tries a hard link,
/// which no directory and not every filesystem can have): the name is taken by an empty entry
/// first, and the rename replaces that.
#[cfg(unix)]
fn rename_over_empty(from: &Path, to: &Path) -> Result<()> {
    let is_dir = from.symlink_metadata()?.is_dir();
    let taken = if is_dir {
        fs::create_dir(to)?;
        None
    } else {
        id(&fs::File::create_new(to)?.metadata()?)
    };
    let done = fs::rename(from, to);
    // Only the empty entry goes: a directory with something in it stays, a file is compared.
    if done.is_err() && is_dir {
        let _ignored = fs::remove_dir(to);
    } else if done.is_err() && id_at(to) == taken {
        let _ignored = fs::remove_file(to);
    }
    done
}

/// By path, after [`Dir::free_name`]: `tempfile` would change the attributes of `from`.
#[cfg(not(unix))]
fn rename_new(from: &Path, to: &Path) -> Result<()> {
    fs::rename(from, to)
}

/// How [`block`] left a location.
#[derive(Debug)]
pub(super) enum Outcome {
    /// Nothing there runs programs for git any more.
    Safe,
    /// One of the user's own repositories stands there, without new findings; not touched.
    Own,
    /// It may still be active.
    Failed(Error),
}

/// One look at a location.
enum Step {
    /// Nothing to hide.
    Quiet,
    Renamed,
    Own,
    /// Renamed, but its `HEAD` is still there.
    Half(Error),
}

/// Makes the repository at `location` under `roots` invisible to git: a `.git` entry is renamed to
/// `.git.naparnik-blocked` (then `-2`, `-3`, ... when taken), and every entry named `HEAD` (any
/// case) in the git directory left there - the renamed `.git` directory or the bare repository at
/// `location` - gets [`BLOCKED_SUFFIX`] too (without `HEAD` git takes no directory for a
/// repository). The renames, in order, and how the location was left.
pub(super) fn block(roots: &[PathBuf], location: &Path, own: &Own) -> (Vec<Rename>, Outcome) {
    let mut renamed = Vec::new();
    let mut last = Error::from(ErrorKind::ResourceBusy);
    for _ in 0..ATTEMPTS {
        last = match look(roots, location, own, &mut renamed) {
            Ok(Step::Own) => return (renamed, Outcome::Own),
            Ok(Step::Half(error)) => return (renamed, Outcome::Failed(error)),
            Ok(Step::Renamed) => ErrorKind::ResourceBusy.into(),
            Ok(Step::Quiet) => ErrorKind::NotFound.into(),
            Err(error) => error,
        };
        let is_gone = matches!(last.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
        if is_gone && !renamed.is_empty() {
            return (renamed, Outcome::Safe);
        }
    }
    (renamed, Outcome::Failed(last))
}

/// Looks at `location` from its root and hides the repository that stands there now.
fn look(roots: &[PathBuf], location: &Path, own: &Own, renamed: &mut Vec<Rename>) -> Result<Step> {
    let name = location.file_name().unwrap_or_default().to_string_lossy();
    if crate::names::protected_key(&name) != GIT_DIR {
        return look_bare(&Dir::reach(roots, location)?, own, renamed);
    }
    let dir = Dir::reach(roots, location.parent().unwrap_or(location))?;
    let entry = dir.here().join(&*name);
    let seen = id_at(&entry);
    let findings = git_config::location_findings(&entry);
    if findings.is_empty() {
        return Ok(Step::Quiet);
    }
    if own.is_unchanged(seen, &entry, &findings) {
        return Ok(Step::Own);
    }
    let hidden = dir.hide(&name, seen, own)?;
    renamed.push(dir.shown(&name, &hidden.name));
    match dir.hide_inside(&hidden, own, renamed) {
        Ok(()) => Ok(Step::Renamed),
        Err(error) => Ok(Step::Half(error)),
    }
}

/// [`look`] for a directory that is a git directory itself.
fn look_bare(dir: &Dir, own: &Own, renamed: &mut Vec<Rename>) -> Result<Step> {
    let findings = git_config::findings(&dir.here());
    if own.is_unchanged(dir.id(), &dir.here(), &findings) {
        return Ok(Step::Own);
    }
    if findings.is_empty() || dir.heads()?.is_empty() {
        return Ok(Step::Quiet);
    }
    dir.hide_heads(own, renamed)?;
    Ok(Step::Renamed)
}

#[cfg(test)]
#[cfg(unix)]
mod tests;
