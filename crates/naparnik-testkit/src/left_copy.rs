//! What an agent of an ended session leaves when its copy was not removed, made by git alone.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const NAME: &str = "naparnik-aaaaaaaaaaaaaaaa";

fn git(root: &Path, args: &[&str]) -> io::Result<()> {
    let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let out = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", nothing)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()?;
    if out.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&out.stderr);
    Err(io::Error::other(format!("{args:?}: {error}")))
}

fn text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Makes `project` a repository whose settings include the file `included`, and in the directory
/// `data` of the program a copy that an agent of the session `session_id` has left, marked for
/// removal. The path of the copy.
///
/// The reason of its lock ends with a space: git drops it, the cleanup without git does not and keeps
/// the copy. So a sweep removes the copy only when it accepts `included`.
pub fn leave_copy(
    project: &Path,
    data: &Path,
    session_id: &str,
    included: &Path,
) -> io::Result<PathBuf> {
    git(project, &["init", "-q"])?;
    git(project, &["commit", "-qm", "work", "--allow-empty"])?;
    let dir = data.join("agents").join(session_id);
    fs::create_dir_all(&dir)?;
    let copy = dir.join(NAME);
    git(
        project,
        &["worktree", "add", "-q", "--detach", text(&copy)?],
    )?;
    let entry = project.join(".git").join("worktrees").join(NAME);
    fs::write(entry.join("locked"), format!("{NAME} \n"))?;
    for name in ["project", "original"] {
        fs::write(dir.join(name), text(project)?)?;
    }
    fs::write(copy.with_extension("ready"), "")?;
    git(project, &["config", "include.path", text(included)?])?;
    Ok(copy)
}
