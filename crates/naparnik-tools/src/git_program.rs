//! Which git the program starts itself: for `/diff` and for the copies of a repository.

use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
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
    if is_mise(&link, &found) {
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

/// Whether the git at `link`, which leads to `found`, is mise. On Unix a shim is a link to mise; on
/// Windows it may be a program of its own under the name of git, known only by its directory.
fn is_mise(link: &Path, found: &Path) -> bool {
    let is_shim = |file: &Path| file.parent().is_some_and(is_shims_of_mise);
    let is_copy = cfg!(windows) && (is_shim(link) || is_shim(found));
    is_copy || found.ends_with("mise") || found.ends_with("mise.exe")
}

/// What mise writes into the `.mode` of its directory of shims on Windows: how it has made them, or
/// that it has not finished.
const SHIM_MODES: [&str; 5] = ["exe", "file", "hardlink", "symlink", "incomplete"];

/// More than any of [`SHIM_MODES`] with the end of its line. The rest of a longer file is not read.
const MARK_BYTES: u64 = 64;

/// Whether the file `mark` has what mise writes there. One that cannot be read may be of mise, and
/// then its shim must not be started as git.
fn is_mode_of_mise(mark: &Path) -> bool {
    let mut mode = Vec::new();
    let read = File::open(mark).and_then(|file| file.take(MARK_BYTES).read_to_end(&mut mode));
    read.is_err()
        || SHIM_MODES
            .iter()
            .any(|it| it.as_bytes() == mode.trim_ascii())
}

/// mise marks its directory of shims with the file `.mode`. An older one has none, but the directory
/// of the installations is beside it. Other programs keep a `shims` too, without either. The user may
/// give the directory of mise another name (`shims_dir`): then only the text of the mark tells it from
/// a `.mode` of another program.
fn is_shims_of_mise(dir: &Path) -> bool {
    let name = dir.file_name();
    let is_named = name.is_some_and(|name| name.eq_ignore_ascii_case("shims"));
    let mark = dir.join(".mode");
    if is_named {
        return mark.is_file() || dir.with_file_name("installs").is_dir();
    }
    mark.is_file() && is_mode_of_mise(&mark)
}

/// Where an installation may have git; the first one there counts. Git for Windows has it in both
/// directories.
const PLACES: &[&str] = if cfg!(windows) {
    &["cmd", "bin"]
} else {
    &["bin"]
};

/// The git of the installation `version`. `None`: the way to it is not safe.
fn installed_git(outside: &Outside, base: &Path, version: &Path) -> Option<Found> {
    for place in PLACES {
        let found = outside.find(base, &version.join(place).join(NAME))?;
        if found != Found::Nothing {
            return Some(found);
        }
    }
    Some(Found::Nothing)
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
        let Found::File(real) = installed_git(outside, base, &version)? else {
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

#[cfg(all(test, windows))]
mod windows_tests;
