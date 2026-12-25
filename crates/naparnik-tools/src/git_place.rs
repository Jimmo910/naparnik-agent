//! Where the settings of a repository may lie. The program looks at them before it starts git with them
//! (`/diff` without a sandbox, the copies of a repository), so they must lie where nobody but the user
//! changes them in between: in `.git`, or outside of everything that commands may write, and on a disk
//! of this computer. For the files that the settings include only the second will do ([`outside`]).

pub(crate) mod outside;

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};

use crate::git_settings::SettingsError;

const GIT: &str = ".git";

/// The directories in a `.git` that have settings of their own. Commands cannot write there.
const INNER: [&str; 2] = ["modules", "worktrees"];

/// Checks the places of the settings that git reads for the work tree `top`: `git_dir` and
/// `common_dir` are the answers of `rev-parse --absolute-git-dir` and `--git-common-dir`. Commands may
/// write `top` and `writable`. `projects`: the project of the user and, when that is a copy, its
/// original. `top` may be a copy on another disk, and it is what git says, so it does not count as
/// one. What is refused:
/// - a directory on a network drive, unless one of `projects` is there;
/// - a directory that commands may write, except a `.git` (of `top` only its own);
/// - a common directory that is not the one of a linked worktree (`<common>/worktrees/<name>`);
/// - a link in place of a file with settings, and one that commands may replace on the way there.
pub fn check(
    top: &Path,
    git_dir: &Path,
    common_dir: &Path,
    writable: &[PathBuf],
    projects: &[PathBuf],
) -> Result<(), SettingsError> {
    let real = |path: &Path| path.canonicalize().map_err(|_| elsewhere(path));
    let (top, git_dir, common_dir) = (real(top)?, real(git_dir)?, real(common_dir)?);
    let open = Open {
        top: top.clone(),
        writable: present(writable),
    };
    let projects = present(projects);
    for dir in [&common_dir, &git_dir] {
        if !is_near(dir, &projects) {
            return Err(SettingsError::Network(dir.clone()));
        }
        if !open.keeps(dir) {
            return Err(elsewhere(dir));
        }
    }
    let linked = common_dir.join("worktrees");
    if git_dir != common_dir && git_dir.parent() != Some(linked.as_path()) {
        return Err(elsewhere(&common_dir));
    }
    let common = git_dir.join("commondir");
    let settings = [
        common_dir.join("config"),
        git_dir.join("config.worktree"),
        common.clone(),
    ];
    if let Some(link) = settings.into_iter().find(|file| file.is_symlink()) {
        return Err(SettingsError::Linked(link));
    }
    open.leads(&top.join(GIT), "gitdir: ", &git_dir)?;
    open.leads(&common, "", &common_dir)
}

fn elsewhere(path: &Path) -> SettingsError {
    SettingsError::Elsewhere(path.to_owned())
}

/// Those of `dirs` that are there, canonical: nothing lies in the others.
fn present(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let dirs = dirs.iter().map(|dir| dir.canonicalize());
    dirs.filter_map(Result::ok).collect()
}

/// Whether `path` is on a disk of this computer or on the network drive of one of `projects`. All are
/// canonical: whatever the spelling, a network drive then begins with its server and its share.
fn is_near(path: &Path, projects: &[PathBuf]) -> bool {
    let mut own = projects.iter().filter_map(|project| share(project));
    share(path).is_none_or(|it| own.any(|own| own.eq_ignore_ascii_case(it)))
}

/// What a canonical `path` begins with when that is no disk of this computer (Windows).
fn share(path: &Path) -> Option<&OsStr> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => None,
            _ => Some(prefix.as_os_str()),
        },
        _ => None,
    }
}

/// What commands may write, canonical.
struct Open {
    top: PathBuf,
    writable: Vec<PathBuf>,
}

impl Open {
    /// Whether commands cannot change the settings in `dir`: it is outside, or a `.git`.
    fn keeps(&self, dir: &Path) -> bool {
        if let Ok(rest) = dir.strip_prefix(&self.top) {
            return rest.starts_with(GIT) && is_git(rest);
        }
        let below = |open: &PathBuf| dir.strip_prefix(open).ok();
        self.writable.iter().filter_map(below).all(is_git)
    }

    fn holds(&self, dir: &Path) -> bool {
        dir.starts_with(&self.top) || self.writable.iter().any(|open| dir.starts_with(open))
    }

    /// Checks the way that `pointer` shows to the directory `target`: a link, or a file with the path
    /// after `mark`. None is there when `pointer` is a directory or missing.
    fn leads(&self, pointer: &Path, mark: &str, target: &Path) -> Result<(), SettingsError> {
        let named = if pointer.is_symlink() {
            fs::read_link(pointer).ok()
        } else if pointer.is_dir() {
            return Ok(());
        } else {
            match fs::read_to_string(pointer) {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                text => text.ok().and_then(|text| {
                    let path = text.strip_prefix(mark)?.trim_end_matches(['\n', '\r']);
                    Some(PathBuf::from(path))
                }),
            }
        };
        let base = pointer.parent().unwrap_or(pointer);
        let way = named.map(|path| base.join(path));
        let is_fixed = |way: &PathBuf| {
            way.canonicalize().is_ok_and(|real| real == target)
                && !way.ancestors().any(|step| self.may_replace(step))
        };
        if way.as_ref().is_some_and(is_fixed) {
            return Ok(());
        }
        Err(elsewhere(way.as_deref().unwrap_or(pointer)))
    }

    /// Whether `step` is a link that commands may replace by another.
    fn may_replace(&self, step: &Path) -> bool {
        let dir = step.parent().and_then(|dir| dir.canonicalize().ok());
        step.is_symlink() && dir.is_none_or(|dir| self.holds(&dir))
    }
}

/// Whether `rest`, a path below a directory that commands may write, is a `.git` or one of [`INNER`]
/// in it.
fn is_git(rest: &Path) -> bool {
    let names = rest.components().map(Component::as_os_str);
    let mut names = names.skip_while(|name| *name != GIT);
    let inner = |name: &OsStr| INNER.iter().any(|it| name == *it);
    names.next().is_some() && names.next().is_none_or(inner)
}

#[cfg(test)]
mod tests;
