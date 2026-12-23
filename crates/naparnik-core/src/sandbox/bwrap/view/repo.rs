//! The git directory of a project whose `.git` does not hold it: a worktree (a code agent's copy
//! is one), a submodule, a project inside a repository. git needs it to read.
//!
//! The project may be a stranger's, and a command may write its `.git` file. So what the file names
//! is shown only when the user's own repository says the same.

use std::fs;
use std::path::{Path, PathBuf};

use crate::sandbox::git::GIT_DIR;
use crate::sandbox::git_config::{git_dir_of, read_small_bytes};

/// The git directory the project at `project` (canonical) belongs to.
pub(super) fn git_dir(project: &Path) -> Option<PathBuf> {
    let has_git = |dir: &&Path| dir.join(GIT_DIR).symlink_metadata().is_ok();
    let at = project.ancestors().find(has_git)?;
    let entry = at.join(GIT_DIR);
    let real = git_dir_of(&entry)?;
    if entry.symlink_metadata().ok()?.is_dir() {
        return Some(real);
    }
    worktree_of(&entry, &real).or_else(|| {
        // A submodule: its directory lies in the one of the repository around it.
        let outer = git_dir(at.parent()?)?;
        real.starts_with(outer).then_some(real)
    })
}

/// The common directory of the worktree whose `.git` file is `entry` and whose own directory is
/// `real`: it lies in `worktrees` of the common one and names `entry` as its worktree.
fn worktree_of(entry: &Path, real: &Path) -> Option<PathBuf> {
    let named = |file: &str| {
        let content = read_small_bytes(&real.join(file)).ok()??;
        let content = String::from_utf8(content).ok()?;
        fs::canonicalize(real.join(content.trim_end_matches(['\n', '\r']))).ok()
    };
    let common = named("commondir")?;
    let is_ours = named("gitdir")? == fs::canonicalize(entry).ok()?;
    (is_ours && real.parent()? == common.join("worktrees")).then_some(common)
}
