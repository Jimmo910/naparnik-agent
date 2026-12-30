//! Where a file may lie that the settings of a repository include. Git goes the whole way to it each
//! time it is started. So the file, every directory and every link on the way have to be outside of
//! everything that commands may write. The file system check accepts local disks, the project's
//! network drive and the directories leading to the project. A relative path may begin by going
//! up from the settings out of the project.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use super::{Mounts, Open, elsewhere, is_near, present};
use crate::git_settings::SettingsError;

/// As many as Linux follows.
const MAX_LINKS: usize = 40;

/// The directories at the root of a Unix system where a name does not stand for one and the same file.
const LIVE: [&str; 3] = ["dev", "proc", ".vol"];

/// What is outside, for one work tree.
pub(crate) struct Outside {
    open: Open,
    /// The directories of `open`, which may have other names too.
    ids: Vec<Id>,
    /// Directories that commands may write once they are there: the one above, and the first name
    /// that is missing in it.
    missing: Vec<(PathBuf, OsString)>,
    /// Canonical.
    projects: Vec<PathBuf>,
    /// The mount snapshot returned by [`super::check`].
    mounts: Option<Mounts>,
}

/// What is at a place outside.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Found {
    /// An ordinary file: its canonical path.
    File(PathBuf),
    /// Nothing yet, and commands cannot put a file there.
    Nothing,
}

pub(crate) enum Refusal {
    Path,
    UnknownDisk(PathBuf),
}

impl Outside {
    /// The arguments are those of [`super::check`].
    pub(crate) fn new(
        top: &Path,
        writable: &[PathBuf],
        projects: &[PathBuf],
    ) -> Result<Self, SettingsError> {
        let top = top.canonicalize().map_err(|_| elsewhere(top))?;
        let writable_now = present(writable);
        let dirs = writable_now.iter().chain([&top]);
        Ok(Self {
            ids: dirs.filter_map(|dir| id(dir)).collect(),
            missing: writable.iter().filter_map(|dir| missing(dir)).collect(),
            projects: present(projects),
            mounts: None,
            open: Open {
                top,
                writable: writable_now,
            },
        })
    }

    pub(crate) fn with_mounts(mut self, mounts: Mounts) -> Self {
        self.mounts = Some(mounts);
        self
    }

    /// Goes to `file`, a relative path from the directory `base`, which has to be a place that was
    /// checked before. `None`: the way is not all outside, or there is something else than a file.
    /// How many names the file has is not looked at ([`super::check_names`]).
    pub(crate) fn find(&self, base: &Path, file: &Path) -> Option<Found> {
        self.locate(base, file).ok()
    }

    /// Keep an inconclusive disk check distinct when reporting an include.
    pub(crate) fn locate(&self, base: &Path, file: &Path) -> Result<Found, Refusal> {
        let mut way = Way::new(base, file).ok_or(Refusal::Path)?;
        self.leave_project(&mut way)?;
        while let Some(step) = way.rest.pop() {
            let dir = self.directory(&way.at)?;
            let Step::Into(name) = step else {
                self.up(&mut way)?;
                continue;
            };
            let next = way.next(&name).ok_or(Refusal::Path)?;
            match next.symlink_metadata() {
                Ok(meta) if meta.is_symlink() => {
                    self.check_disk(&dir, false)?;
                    way.follow(&next).ok_or(Refusal::Path)?;
                }
                Ok(_) => way.at = next,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    self.check_disk(&dir, false)?;
                    return self
                        .stays_closed(&way, &name)
                        .then_some(Found::Nothing)
                        .ok_or(Refusal::Path);
                }
                Err(_) => return Err(Refusal::Path),
            }
        }
        if !way.at.is_file() {
            return Err(Refusal::Path);
        }
        let real = self.closed_path(&way.at).ok_or(Refusal::Path)?;
        self.check_disk(&real, false)?;
        Ok(Found::File(real))
    }

    /// Takes the first steps of `way` when they lead up from settings that lie in the work tree or in
    /// a project, till the way is out of it: these are the directories the settings are in themselves.
    fn leave_project(&self, way: &mut Way) -> Result<(), Refusal> {
        let own = self.projects.iter().chain([&self.open.top]);
        let own = own.filter(|dir| way.at.starts_with(dir));
        let Some(own) = own.max_by_key(|dir| dir.components().count()) else {
            return Ok(());
        };
        while way.at.starts_with(own) && matches!(way.rest.last(), Some(Step::Up)) {
            way.rest.pop();
            self.up(way)?;
        }
        Ok(())
    }

    /// A parent step can cross a mount over / even though an absolute path starts below it.
    fn up(&self, way: &mut Way) -> Result<(), Refusal> {
        way.up().ok_or(Refusal::Path)?;
        #[cfg(target_os = "linux")]
        if way.at == Path::new("/") && self.mounts.as_ref().is_some_and(|m| m.table.covered_root())
        {
            return Err(Refusal::UnknownDisk(way.at.clone()));
        }
        Ok(())
    }

    /// A path may pass through a directory leading to a project.
    fn directory(&self, path: &Path) -> Result<PathBuf, Refusal> {
        let dir = self.closed_path(path).ok_or(Refusal::Path)?;
        let above = self
            .projects
            .iter()
            .any(|project| project.starts_with(&dir));
        if !above {
            self.check_disk(&dir, true)?;
        }
        Ok(dir)
    }

    /// A link or a missing name relies on its containing directory, even on an automount.
    fn check_disk(&self, real: &Path, through: bool) -> Result<(), Refusal> {
        match &self.mounts {
            Some(mounts) => mounts
                .check_disk(real, &self.projects, through)
                .map_err(|error| match error {
                    SettingsError::UnknownDisk(path) => Refusal::UnknownDisk(path),
                    _ => Refusal::Path,
                }),
            None if is_near(real, &self.projects) => Ok(()),
            None => Err(Refusal::Path),
        }
    }

    /// The canonical path if it lies outside what commands may write.
    fn closed_path(&self, path: &Path) -> Option<PathBuf> {
        let real = path.canonicalize().ok()?;
        let closed = !self.open.holds(&real) && id(&real).is_none_or(|it| !self.ids.contains(&it));
        closed.then_some(real)
    }

    /// Whether commands cannot make the `name` that is missing at the end of `way`.
    fn stays_closed(&self, way: &Way, name: &OsStr) -> bool {
        let is_straight = way.rest.iter().all(|step| matches!(step, Step::Into(_)));
        let mut missing = self.missing.iter();
        is_straight
            && !missing.any(|(dir, first)| is_same(dir, &way.at) && may_be_same(first, name))
    }
}

/// Follow a Git directory link from the canonical project directory under a covered root.
#[cfg(target_os = "linux")]
pub(super) fn check_git_link(top: &Path, link: &Path) -> Result<(), SettingsError> {
    let unknown = || SettingsError::UnknownDisk(link.to_owned());
    let mut way = Way {
        at: top.to_owned(),
        rest: Vec::new(),
        links: 0,
    };
    way.follow(link).ok_or_else(unknown)?;
    while let Some(step) = way.rest.pop() {
        let Step::Into(name) = step else {
            way.up().ok_or_else(unknown)?;
            if way.at == Path::new("/") {
                return Err(unknown());
            }
            continue;
        };
        let next = way.next(&name).ok_or_else(unknown)?;
        if next.symlink_metadata().map_err(|_| unknown())?.is_symlink() {
            way.follow(&next).ok_or_else(unknown)?;
        } else {
            way.at = next;
        }
    }
    Ok(())
}

/// One step on the way to a file.
enum Step {
    /// `..`
    Up,
    Into(OsString),
}

/// Where an absolute `path` begins, and its steps, the first one last. `None`: the beginning depends
/// on the disk or the directory in use (Windows).
fn steps(path: &Path) -> Option<(Option<PathBuf>, Vec<Step>)> {
    let mut start = PathBuf::new();
    let mut steps = Vec::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => start.push(part),
            Component::CurDir => {}
            Component::ParentDir => steps.push(Step::Up),
            Component::Normal(name) => steps.push(Step::Into(name.to_owned())),
        }
    }
    steps.reverse();
    if start.as_os_str().is_empty() {
        return Some((None, steps));
    }
    start.is_absolute().then_some((Some(start), steps))
}

/// How far the way to a file is gone.
struct Way {
    /// A path without links.
    at: PathBuf,
    /// What is left, the next step last.
    rest: Vec<Step>,
    links: usize,
}

impl Way {
    fn new(base: &Path, file: &Path) -> Option<Self> {
        let (start, rest) = steps(file)?;
        let links = base.ancestors().filter(|dir| dir.is_symlink()).count();
        Some(match start {
            Some(at) => Self { at, rest, links: 0 },
            None => Self {
                at: base.canonicalize().ok()?,
                rest,
                links,
            },
        })
    }

    /// Goes to the directory above. On Windows `..` after a link is not the directory above the place
    /// the link leads to: `None`.
    fn up(&mut self) -> Option<()> {
        self.at.pop();
        (self.links == 0 || !cfg!(windows)).then_some(())
    }

    /// The path of `name` in the directory reached.
    fn next(&self, name: &OsStr) -> Option<PathBuf> {
        let next = self.at.join(name);
        (is_exact(name) && !is_live(&next)).then_some(next)
    }

    /// Goes on where `link`, which is in the directory reached, leads to.
    fn follow(&mut self, link: &Path) -> Option<()> {
        self.links += 1;
        let (start, steps) = steps(&fs::read_link(link).ok()?)?;
        if let Some(start) = start {
            self.at = start;
        }
        self.rest.extend(steps);
        (self.links <= MAX_LINKS).then_some(())
    }
}

/// Whether `path` is in one of [`LIVE`]. Some file systems do not tell capital letters from small
/// ones.
fn is_live(path: &Path) -> bool {
    let first = path.components().nth(1);
    cfg!(unix)
        && first.is_some_and(|first| {
            let first = first.as_os_str();
            LIVE.iter().any(|dir| first.eq_ignore_ascii_case(dir))
        })
}

/// Whether Windows takes `name` as it is: it drops a dot or a space at the end, and a `:` begins the
/// name of a part of a file.
fn is_exact(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    !cfg!(windows) || !(name.contains(':') || name.ends_with(['.', ' ']))
}

/// For a directory that is not there: the first one above it that is, and the name missing in it.
fn missing(dir: &Path) -> Option<(PathBuf, OsString)> {
    if dir.canonicalize().is_ok() {
        return None;
    }
    dir.ancestors().find_map(|step| {
        let above = step.parent()?.canonicalize().ok()?;
        Some((above, step.file_name()?.to_owned()))
    })
}

/// Whether two names in one directory may be the same for its file system. Only of plain names it is
/// known when they are not.
fn may_be_same(one: &OsStr, other: &OsStr) -> bool {
    let plain = |name: &OsStr| {
        let name = name.to_str()?.to_ascii_lowercase();
        let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        (name.chars().all(is_plain) && !name.ends_with('.')).then_some(name)
    };
    match (plain(one), plain(other)) {
        (Some(one), Some(other)) => one == other,
        _ => true,
    }
}

/// The file system and the number of a file in it.
type Id = (u64, u64);

#[cfg(unix)]
fn id(path: &Path) -> Option<Id> {
    use std::os::unix::fs::MetadataExt as _;
    path.metadata().ok().map(|meta| (meta.dev(), meta.ino()))
}

/// On Windows a canonical path is the only one.
#[cfg(not(unix))]
fn id(_: &Path) -> Option<Id> {
    None
}

fn is_same(one: &Path, other: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().ok();
    let id_of_one = id(one);
    real(one) == real(other) || (id_of_one.is_some() && id_of_one == id(other))
}

#[cfg(test)]
mod tests;
