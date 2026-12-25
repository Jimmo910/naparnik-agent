//! Remove a detached agent copy when the settings forbid further Git commands.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::config::find_project_root;
use naparnik_core::sandbox::git_config::{git_dir_of, read_small};
use tokio_util::sync::CancellationToken;

use super::{Error, REGISTRATIONS, Result, removal_record};

/// The caller may time out or drop this future. A running remove_dir_all cannot be
/// interrupted safely, so its worker keeps the registration lock until it finishes.
pub(super) async fn without_git(
    project: &Path,
    parent: &Path,
    id: &str,
    refusal: Error,
    cancel: &CancellationToken,
) -> Result<()> {
    let job = async {
        let guard = REGISTRATIONS.lock().await;
        let (project, parent, id) = (project.to_owned(), parent.to_owned(), id.to_owned());
        let stop = cancel.child_token();
        let _on_drop = stop.clone().drop_guard();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            if stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
            remove(&project, &parent, &id, refusal)
        })
        .await
        .map_err(std::io::Error::other)?
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout(Duration::from_secs(10), job) =>
            result.map_err(|_| Error::Timeout)?,
    }
}

/// Never prune other registrations. Unlock only after the directory is gone so that
/// Git can prune the record even if the final removal fails.
fn remove(project: &Path, parent: &Path, id: &str, refusal: Error) -> Result<()> {
    let root = parent.canonicalize()?.join(id);
    let entry = registration(project, &root, id).ok_or(refusal)?;
    if root.try_exists()? {
        fs::remove_dir_all(root)?;
    }
    fs::remove_file(entry.join("locked")).map_err(Error::Registration)?;
    fs::remove_dir_all(entry).map_err(Error::Registration)
}

/// The registration belongs to the original repository. The copy's .git file can confirm
/// the directory to remove but cannot choose it.
fn registration(project: &Path, root: &Path, id: &str) -> Option<PathBuf> {
    let top = find_project_root(project).canonicalize().ok()?;
    let git = git_dir_of(&top.join(".git"))?.canonicalize().ok()?;
    let common = match line(&git, "commondir").ok()? {
        Some(path) => git.join(path).canonicalize().ok()?,
        None => git,
    };
    let entry = common.join("worktrees").join(id);
    if entry.canonicalize().ok()? != entry
        || line(&entry, "locked").ok()?? != id
        || named(&entry, "commondir")? != common
        || !matches_copy(root, &entry)?
    {
        return None;
    }
    Some(entry)
}

fn matches_copy(root: &Path, entry: &Path) -> Option<bool> {
    match root.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        _ => return None,
    }
    let pointer = root.join(".git");
    match pointer.symlink_metadata() {
        Ok(meta) if meta.is_file() => Some(
            git_dir_of(&pointer)? == entry
                && named(entry, "gitdir")? == pointer.canonicalize().ok()?,
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            // After a partial removal only the session directory is sure to exist.
            let target = entry.join(line(entry, "gitdir").ok()??);
            let parent = target.parent()?.parent()?.canonicalize().ok()?;
            Some(
                removal_record(root).symlink_metadata().ok()?.is_file()
                    && target.file_name()? == pointer.file_name()?
                    && parent.join(target.parent()?.file_name()?) == root,
            )
        }
        _ => None,
    }
}

fn line(dir: &Path, file: &str) -> std::result::Result<Option<String>, &'static str> {
    let text = read_small(&dir.join(file))?;
    Ok(text.map(|s| s.trim_end_matches(['\r', '\n']).to_owned()))
}

fn named(dir: &Path, file: &str) -> Option<PathBuf> {
    dir.join(line(dir, file).ok()??).canonicalize().ok()
}
