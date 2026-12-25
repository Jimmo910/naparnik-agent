//! Which git the program starts itself: for `/diff` and for the copies of a repository.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::git_place::outside::{Found, Outside};

/// The file name of git on this OS.
pub const NAME: &str = if cfg!(windows) { "git.exe" } else { "git" };

/// Why there is no git to start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProgramError {
    #[error("git executable not found on PATH")]
    Missing,
    #[error("cannot resolve the mise shim to one safe git installation")]
    Mise,
    #[error("the first git on PATH is inside the project: {}", .0.display())]
    InProject(PathBuf),
    #[error("the first git on PATH is in a directory that commands may write: {}", .0.display())]
    Writable(PathBuf),
}

/// Directories excluded from the search, including the copies of all sessions when known.
pub fn excluded(writable: &[PathBuf], data: &Path) -> Vec<PathBuf> {
    let mut dirs = writable.to_vec();
    if !data.as_os_str().is_empty() {
        dirs.push(data.to_owned());
    }
    dirs
}

/// The first git on `path` (the value of `PATH`, relative entries count from `cwd`) as an absolute,
/// canonical path. One inside `project_root` or one of `writable`, the directories sandboxed
/// commands may write, is an error: the next on `path` is not taken instead.
pub fn find(
    path: Option<&OsStr>,
    cwd: &Path,
    project_root: &Path,
    writable: &[PathBuf],
) -> Result<PathBuf, ProgramError> {
    let dirs = path.map(std::env::split_paths).into_iter().flatten();
    // An empty entry is `cwd` too.
    let mut programs = dirs.map(|dir| cwd.join(dir).join(NAME));
    let file = programs
        .find(|file| file.is_file())
        .ok_or(ProgramError::Missing)?;
    let real = |path: &Path| path.canonicalize().map_err(|_| ProgramError::Missing);
    let link = real(file.parent().ok_or(ProgramError::Missing)?)?.join(NAME);
    let found = real(&file)?;
    check(&link, project_root, writable)?;
    if link != found {
        check(&found, project_root, writable)?;
    }
    if found.ends_with("mise") || found.ends_with("mise.exe") {
        let outside = Outside::new(project_root, writable, &[project_root.to_owned()])
            .map_err(|_| ProgramError::Mise)?;
        return mise_git(&outside, &file, &link, &found).ok_or(ProgramError::Mise);
    }
    Ok(found)
}

fn check(found: &Path, project_root: &Path, writable: &[PathBuf]) -> Result<(), ProgramError> {
    let is_in = |dir: &Path| {
        let canonical = dir.canonicalize();
        found.starts_with(canonical.unwrap_or_else(|_| dir.to_path_buf()))
    };
    if is_in(project_root) {
        return Err(ProgramError::InProject(found.to_owned()));
    }
    if writable.iter().any(|dir| is_in(dir)) {
        return Err(ProgramError::Writable(found.to_owned()));
    }
    Ok(())
}

/// A shim named git dispatches according to the current directory. Do not run that dispatcher
/// in a repository. Take the installed executable directly when the choice is unambiguous.
/// Several version names can point to the same installation.
fn mise_git(outside: &Outside, file: &Path, link: &Path, target: &Path) -> Option<PathBuf> {
    let shims = link.parent()?;
    let base = shims.parent()?;
    if !shims.ends_with("shims") || outside.find(base, file)? != Found::File(target.to_owned()) {
        return None;
    }
    let versions = std::fs::read_dir(base.join("installs/git")).ok()?;
    let mut git = None;
    for version in versions {
        let version = version.ok()?.path();
        // mise keeps metadata beside the versions. Follow version aliases such as latest.
        if !version.metadata().ok()?.is_dir() {
            continue;
        }
        let path = version.join("bin").join(NAME);
        let Found::File(real) = outside.find(base, &path)? else {
            continue;
        };
        if !real.ends_with(NAME) || git.as_ref().is_some_and(|other| *other != real) {
            return None;
        }
        git = Some(real);
    }
    git
}

#[cfg(all(test, unix))]
mod tests;
