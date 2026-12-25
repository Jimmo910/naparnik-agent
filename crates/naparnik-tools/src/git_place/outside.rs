//! Where a file may lie that the settings of a repository include. Git goes the whole way to it each
//! time it is started. So the file, every directory and every link on the way have to be outside of
//! everything that commands may write, and on a disk of this computer. Here a `.git` is no exception.

use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use super::{Open, elsewhere, is_near, present};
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
    projects: Vec<PathBuf>,
}

/// What is at a place outside.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Found {
    /// An ordinary file: its canonical path.
    File(PathBuf),
    /// Nothing yet. Only the user can put a file there.
    Nothing,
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
            open: Open {
                top,
                writable: writable_now,
            },
        })
    }

    /// Goes to `file`, a relative path from the directory `base`, which has to be a place that was
    /// checked before. `None`: the way is not all outside, or there is something else than a file.
    pub(crate) fn find(&self, base: &Path, file: &Path) -> Option<Found> {
        let mut way = Way::new(base, file)?;
        while let Some(step) = way.rest.pop() {
            if !self.is_closed(&way.at) {
                return None;
            }
            let Step::Into(name) = step else {
                way.up()?;
                continue;
            };
            let next = way.next(&name)?;
            match next.symlink_metadata() {
                Ok(meta) if meta.is_symlink() => way.follow(&next)?,
                Ok(_) => way.at = next,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    return self.stays_closed(&way, &name).then_some(Found::Nothing);
                }
                Err(_) => return None,
            }
        }
        let is_file = way.at.metadata().is_ok_and(|meta| is_one_file(&meta));
        let real = way.at.canonicalize().ok()?;
        (is_file && self.is_closed(&real)).then_some(Found::File(real))
    }

    /// Whether `path` is there, on a disk of this computer and not among what commands may write.
    fn is_closed(&self, path: &Path) -> bool {
        let Ok(real) = path.canonicalize() else {
            return false;
        };
        is_near(&real, &self.projects)
            && !self.open.holds(&real)
            && id(&real).is_none_or(|it| !self.ids.contains(&it))
    }

    /// Whether commands cannot make the `name` that is missing at the end of `way`.
    fn stays_closed(&self, way: &Way, name: &OsStr) -> bool {
        let is_straight = way.rest.iter().all(|step| matches!(step, Step::Into(_)));
        let mut missing = self.missing.iter();
        is_straight
            && !missing.any(|(dir, first)| is_same(dir, &way.at) && may_be_same(first, name))
    }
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
        let mut way = match start {
            Some(at) => Self { at, rest, links: 0 },
            None => Self {
                at: base.canonicalize().ok()?,
                rest,
                links,
            },
        };
        // These are the directories that the settings with the include are in themselves.
        while matches!(way.rest.last(), Some(Step::Up)) {
            way.rest.pop();
            way.up()?;
        }
        Some(way)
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

/// Whether it is an ordinary file with one name.
#[cfg(unix)]
fn is_one_file(meta: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    meta.is_file() && meta.nlink() == 1
}

#[cfg(not(unix))]
fn is_one_file(meta: &Metadata) -> bool {
    meta.is_file()
}

#[cfg(test)]
mod tests;
