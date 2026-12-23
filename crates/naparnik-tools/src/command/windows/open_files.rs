//! Files and directories in a closed directory (`.git/hooks`, `modules`, `worktrees`, the project
//! settings) with an entry of their own that lets everybody change them. Everyone is one of the SIDs
//! of a command, and Windows takes the own entries of an object before the inherited ones, so the ban
//! on the directory does not hold for them: each gets a ban of its own. `naparnik sandbox clean`
//! takes it off like every entry of ours.

use std::cell::Cell;
use std::fs::{self, DirEntry, FileType};
use std::io;
use std::path::{Path, PathBuf};

use naparnik_core::sandbox::SandboxError;
use naparnik_core::sandbox::windows::Problem;
use naparnik_winsandbox as calls;

use super::backend::access_list;

/// Files and directories looked at in one closed directory, at most; with more the command is refused.
pub(super) const MAX_OBJECTS: usize = 100_000;

/// Refuses `top` when it holds more than `limit`. Changes nothing: asked before the rights are handed
/// out, which takes long, so that a refused command does not hand them out each time.
pub(super) fn count(top: &Path, limit: usize) -> Result<(), SandboxError> {
    walk(top, limit, |entry| {
        let kind = kind_of(entry)?;
        Ok(kind.is_some_and(|kind| kind.is_dir()).then(|| entry.path()))
    })
}

/// Closes for `sid` what is open to everybody below `top`.
pub(super) fn close(top: &Path, sid: &str, limit: usize) -> Result<(), SandboxError> {
    any(top, limit, |path| calls::close_if_open(path, sid)).map(drop)
}

/// Something below `top` is open to everybody, whatever the ban for `sid` says. Changes nothing.
pub(super) fn is_any_open(top: &Path, sid: &str, limit: usize) -> Result<bool, SandboxError> {
    any(top, limit, |path| calls::is_open(path, sid))
}

/// Asks `ask` about everything below `top`, a directory before what is in it; it said yes at least once.
fn any(
    top: &Path,
    limit: usize,
    ask: impl Fn(&Path) -> io::Result<bool>,
) -> Result<bool, SandboxError> {
    let found = Cell::new(false);
    walk(top, limit, |entry| {
        let path = entry.path();
        let Some(kind) = kind_of(entry)? else {
            return Ok(None);
        };
        let is_yes = unless_gone(&path, ask(&path))?.unwrap_or_default();
        found.set(found.get() || is_yes);
        Ok(kind.is_dir().then_some(path))
    })?;
    Ok(found.get())
}

/// Calls `visit` for everything below `top`; it gives back a directory to be entered. Links are not
/// followed.
fn walk(
    top: &Path,
    limit: usize,
    visit: impl Fn(&DirEntry) -> Result<Option<PathBuf>, SandboxError>,
) -> Result<(), SandboxError> {
    let mut stack = vec![top.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        for entry in entries(&dir)? {
            seen += 1;
            if seen > limit {
                let path = top.to_path_buf();
                return Err(Problem::TooManyClosed { path, limit }.into());
            }
            stack.extend(visit(&entry)?);
        }
    }
    Ok(())
}

/// What is in `dir`; nothing when it was removed meanwhile.
fn entries(dir: &Path) -> Result<Vec<DirEntry>, SandboxError> {
    let all = fs::read_dir(dir).and_then(Iterator::collect);
    unless_gone(dir, all).map(Option::unwrap_or_default)
}

/// What `entry` is; `None`: a link, or it was removed meanwhile.
fn kind_of(entry: &DirEntry) -> Result<Option<FileType>, SandboxError> {
    let kind = unless_gone(&entry.path(), entry.file_type())?;
    Ok(kind.filter(|kind| !kind.is_symlink()))
}

/// `None` when `path` is not there any more; every other error refuses the command.
fn unless_gone<T>(path: &Path, result: io::Result<T>) -> Result<Option<T>, SandboxError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(access_list(path, &e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_many_files_are_a_refusal() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        for name in ["a", "b", r"sub\c"] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        let sid = naparnik_core::sandbox::windows::root_sid(dir.path());
        assert_eq!(close(dir.path(), &sid, 4), Ok(()), "control");
        assert_eq!(count(dir.path(), 4), Ok(()), "control");
        let path = dir.path().to_path_buf();
        let refused = Problem::TooManyClosed { path, limit: 3 };
        assert_eq!(count(dir.path(), 3), Err(refused.clone().into()));
        assert_eq!(close(dir.path(), &sid, 3), Err(refused.into()));
    }
}
