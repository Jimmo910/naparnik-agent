//! Remove a detached agent copy when the settings forbid further Git commands or Git has no
//! registration of it any more.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::config::find_project_root;
use naparnik_core::sandbox::git_config::{git_dir_of, read_small};
use tokio_util::sync::CancellationToken;

use super::{Error, REGISTRATIONS, Result, is_copy_id, is_ready};

/// The copy to remove and the projects whose repository may have it registered.
struct Job {
    projects: Vec<PathBuf>,
    parent: PathBuf,
    id: String,
    /// A repository that is not there does not keep the copy.
    is_last: bool,
}

/// What the repository of a project knows about a copy.
enum Known {
    /// The registration, checked.
    Ours(PathBuf),
    /// Something else has the place of the registration, or it names another directory.
    Other,
    Nothing,
    /// There is no repository to ask.
    Away,
}

/// Removes the copy `id` in `parent` when no Git may be started for `project`. What Git has
/// registered has to match the copy; `refusal` is the error when it does not.
pub async fn without_git(
    project: &Path,
    parent: &Path,
    id: &str,
    refusal: Error,
    cancel: &CancellationToken,
) -> Result<()> {
    if !is_copy_id(id) {
        return Err(Error::Ownership);
    }
    let job = Job {
        projects: vec![project.to_owned()],
        parent: parent.to_owned(),
        id: id.to_owned(),
        is_last: false,
    };
    run(job, refusal, cancel).await
}

/// Removes the copy `id` of a session that is deleted, also when the repositories of `projects` are
/// gone. Needs the record of [`super::removal_record`]. A repository that is there still decides.
pub async fn remove_orphan(
    projects: Vec<PathBuf>,
    parent_dir: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    if !is_copy_id(id) || !is_ready(&parent_dir.join(id)) {
        return Err(Error::Ownership);
    }
    let job = Job {
        projects,
        parent: parent_dir.to_owned(),
        id: id.to_owned(),
        is_last: true,
    };
    run(job, Error::Ownership, cancel).await
}

/// The caller may time out or drop this future. A running remove_dir_all cannot be
/// interrupted safely, so its worker keeps the registration lock until it finishes.
async fn run(job: Job, refusal: Error, cancel: &CancellationToken) -> Result<()> {
    const LIMIT: Duration = Duration::from_secs(10);
    let work = async {
        let guard = REGISTRATIONS.lock().await;
        let stop = cancel.child_token();
        let _on_drop = stop.clone().drop_guard();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            if stop.is_cancelled() {
                return Err(Error::Cancelled);
            }
            remove(&job, refusal)
        })
        .await
        .map_err(std::io::Error::other)?
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout(LIMIT, work) =>
            result.map_err(|_| Error::RemovalTimeout(LIMIT))?,
    }
}

fn remove(job: &Job, refusal: Error) -> Result<()> {
    let root = job.parent.canonicalize()?.join(&job.id);
    for project in &job.projects {
        match known(project, &root, &job.id) {
            Known::Ours(entry) => return remove_registered(&root, &entry),
            Known::Nothing => {}
            Known::Away if job.is_last => {}
            Known::Away | Known::Other => return Err(refusal),
        }
    }
    remove_unregistered(&root, refusal)
}

/// Never prune other registrations. Unlock only after the directory is gone so that
/// Git can prune the record even if the final removal fails.
fn remove_registered(root: &Path, entry: &Path) -> Result<()> {
    if root.try_exists()? {
        fs::remove_dir_all(root)?;
    }
    fs::remove_file(entry.join("locked")).map_err(Error::Registration)?;
    fs::remove_dir_all(entry).map_err(Error::Registration)
}

/// Git drops its registration even when it could not remove all of the directory. The saved record
/// is the only permission then. A copy whose .git still leads to a repository stays.
fn remove_unregistered(root: &Path, refusal: Error) -> Result<()> {
    if !is_ready(root) || git_dir_of(&root.join(".git")).is_some() {
        return Err(refusal);
    }
    match root.symlink_metadata() {
        Ok(meta) if meta.is_dir() => Ok(fs::remove_dir_all(root)?),
        Ok(_) => Err(refusal),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn known(project: &Path, root: &Path, id: &str) -> Known {
    let Some(common) = common_dir(project) else {
        return Known::Away;
    };
    let entry = common.join("worktrees").join(id);
    match entry.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Known::Nothing,
        _ if is_registration(&common, &entry, root, id) == Some(true) => Known::Ours(entry),
        _ => Known::Other,
    }
}

fn common_dir(project: &Path) -> Option<PathBuf> {
    let top = find_project_root(project).canonicalize().ok()?;
    let git = git_dir_of(&top.join(".git"))?.canonicalize().ok()?;
    match line(&git, "commondir").ok()? {
        Some(path) => git.join(path).canonicalize().ok(),
        None => Some(git),
    }
}

/// The registration belongs to the original repository. The copy's .git file can confirm
/// the directory to remove but cannot choose it.
fn is_registration(common: &Path, entry: &Path, root: &Path, id: &str) -> Option<bool> {
    Some(
        entry.canonicalize().ok()? == entry
            && line(entry, "locked").ok()?? == id
            && named(entry, "commondir")? == common
            && matches_copy(root, entry)?,
    )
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
                is_ready(root)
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
