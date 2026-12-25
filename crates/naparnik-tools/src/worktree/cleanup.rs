//! Remove a detached agent copy when the settings forbid further Git commands.

use std::fs;
use std::path::{Path, PathBuf};

use naparnik_core::config::find_project_root;
use naparnik_core::sandbox::git_config::{git_dir_of, read_small};

use super::{Error, Result};

/// Called under the registration lock with an already checked id. Keep the original refusal
/// unless both sides identify the same locked copy. Never prune other registrations.
pub(super) fn without_git(project: &Path, parent: &Path, id: &str, refusal: Error) -> Result<()> {
    let root = parent.canonicalize()?.join(id);
    let entry = registration(project, &root, id).ok_or(refusal)?;
    fs::remove_dir_all(root)?;
    fs::remove_dir_all(entry).map_err(Error::Registration)
}

/// The registration belongs to the original repository. The copy's .git file can confirm
/// the directory to remove but cannot choose it.
fn registration(project: &Path, root: &Path, id: &str) -> Option<PathBuf> {
    let pointer = root.join(".git");
    if !root.symlink_metadata().ok()?.is_dir() || !pointer.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let top = find_project_root(project).canonicalize().ok()?;
    let git = git_dir_of(&top.join(".git"))?.canonicalize().ok()?;
    let common = match line(&git, "commondir").ok()? {
        Some(path) => git.join(path).canonicalize().ok()?,
        None => git,
    };
    let entry = common.join("worktrees").join(id);
    if entry.canonicalize().ok()? != entry
        || git_dir_of(&pointer)? != entry
        || line(&entry, "locked").ok()?? != id
        || named(&entry, "gitdir")? != pointer.canonicalize().ok()?
        || named(&entry, "commondir")? != common
    {
        return None;
    }
    Some(entry)
}

fn line(dir: &Path, file: &str) -> std::result::Result<Option<String>, &'static str> {
    let text = read_small(&dir.join(file))?;
    Ok(text.map(|s| s.trim_end_matches(['\r', '\n']).to_owned()))
}

fn named(dir: &Path, file: &str) -> Option<PathBuf> {
    dir.join(line(dir, file).ok()??).canonicalize().ok()
}
