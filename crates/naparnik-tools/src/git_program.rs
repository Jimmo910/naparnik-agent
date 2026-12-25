//! Which git the program starts itself: for `/diff` and for the copies of a repository.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The file name of git on this OS.
pub const NAME: &str = if cfg!(windows) { "git.exe" } else { "git" };

/// Why there is no git to start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProgramError {
    #[error("git executable not found on PATH")]
    Missing,
    #[error("the first git on PATH is inside the project: {}", .0.display())]
    InProject(PathBuf),
    #[error("the first git on PATH is in a directory that commands may write: {}", .0.display())]
    Writable(PathBuf),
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
    let programs = dirs.map(|dir| cwd.join(dir).join(NAME));
    let mut programs = programs.filter(|file| file.is_file());
    let found = programs.find_map(|file| file.canonicalize().ok());
    let found = found.ok_or(ProgramError::Missing)?;
    let is_in = |dir: &Path| {
        let canonical = dir.canonicalize();
        found.starts_with(canonical.unwrap_or_else(|_| dir.to_path_buf()))
    };
    if is_in(project_root) {
        return Err(ProgramError::InProject(found));
    }
    if writable.iter().any(|dir| is_in(dir)) {
        return Err(ProgramError::Writable(found));
    }
    Ok(found)
}
