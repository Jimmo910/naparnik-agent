//! The submodules in the copy of an agent. A patch cannot carry them: `git apply` takes a changed
//! commit of a submodule, ends with success and leaves the submodule as it was. So
//! [`super::finish`] leaves them out of the patch and names those that have changed.
use std::fs;
use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use super::git::Git;
use super::named::{changes, is_submodule, open_copy};
use super::{Error, Result, fields, utf8};

/// The file that describes the submodules. Its change goes with theirs.
const LIST: &str = ".gitmodules";

#[derive(Clone)]
pub(super) struct Submodule {
    path: String,
    commit: String,
    /// Skip-worktree: a sparse checkout has no directory for it.
    skipped: bool,
}

impl Submodule {
    /// From its line of `ls-files -v --stage`.
    fn parse(line: &[u8]) -> Option<Self> {
        let line = String::from_utf8_lossy(line);
        let (about, path) = line.split_once('\t')?;
        Some(Self {
            path: path.to_owned(),
            commit: about.split(' ').nth(2)?.to_owned(),
            skipped: about.starts_with(['S', 's']),
        })
    }
}

/// The submodules in the index.
pub(super) async fn list(git: &Git<'_>) -> Result<Vec<Submodule>> {
    let index = git.run(&["ls-files", "-v", "--stage", "-z"]).await?;
    let submodules = fields(&index).filter(|line| is_submodule(line));
    Ok(submodules.filter_map(Submodule::parse).collect())
}

/// The pathspec of everything but `path` and what is below it.
fn except(path: &str) -> String {
    format!(":(exclude,literal){path}")
}

/// Stages everything but the submodules: Git would look into them and run by their settings.
pub(super) async fn stage_the_rest(git: &Git<'_>, submodules: &[Submodule]) -> Result<()> {
    let others: Vec<String> = submodules.iter().map(|s| except(&s.path)).collect();
    let mut args = vec!["add", "-A", "--", "."];
    args.extend(others.iter().map(String::as_str));
    git.run(&args).await.map(|_| ())
}

/// The submodules (and [`LIST`] with them) that are not what they are in `base`: `known` are those
/// of the index before [`stage_the_rest`].
pub(super) async fn changed(
    git: &Git<'_>,
    base: &str,
    known: &[Submodule],
    cancel: &CancellationToken,
) -> Result<Vec<String>> {
    let (mut names, list_changed) = staged(git, base).await?;
    for submodule in known {
        if !names.contains(&submodule.path) && touched(&git.root, submodule, cancel).await? {
            names.push(submodule.path.clone());
        }
    }
    if list_changed && !names.is_empty() {
        names.push(LIST.to_owned());
    }
    Ok(names)
}

/// The arguments that keep `names` out of a diff.
pub(super) fn leave_out(names: &[String]) -> Vec<String> {
    let mut args = vec!["--".to_owned(), ".".to_owned()];
    args.extend(names.iter().map(|name| except(name)));
    args
}

/// Paths that are a submodule in `base` or in the index and differ, and whether [`LIST`] differs.
async fn staged(git: &Git<'_>, base: &str) -> Result<(Vec<String>, bool)> {
    let args = [
        "diff",
        "--cached",
        "--raw",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--ignore-submodules=none",
        base,
    ];
    let raw = git.run(&args).await?;
    let mut records = fields(&raw);
    let (mut names, mut list_changed) = (Vec::new(), false);
    while let (Some(about), Some(path)) = (records.next(), records.next()) {
        if is_link(about) {
            names.push(utf8(path)?.to_owned());
        }
        list_changed |= path == LIST.as_bytes();
    }
    Ok((names, list_changed))
}

/// By the start of a raw record, `:<old mode> <new mode> `.
fn is_link(about: &[u8]) -> bool {
    let modes = about.strip_prefix(b":").unwrap_or(about);
    modes.split(|&b| b == b' ').take(2).any(|m| m == b"160000")
}

/// Whether the directory of a submodule is neither empty, as in a new copy, nor a clean checkout
/// of its commit. The same for the submodules in it.
async fn touched(top: &Path, submodule: &Submodule, cancel: &CancellationToken) -> Result<bool> {
    let mut pending = in_dir(top, vec![submodule.clone()]);
    while let Some((dir, submodule)) = pending.pop() {
        if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
            if submodule.skipped {
                continue;
            }
            return Ok(true);
        }
        if fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_none()) {
            continue;
        }
        match clean_checkout(&dir, &submodule.commit, cancel).await {
            Ok(Some(inner)) => pending.extend(in_dir(&dir, inner)),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            // One that Git cannot be asked about is not known to be unchanged.
            Ok(None) | Err(_) => return Ok(true),
        }
    }
    Ok(false)
}

/// The submodules of the repository at `dir` when it has `commit` checked out without changes.
async fn clean_checkout(
    dir: &Path,
    commit: &str,
    cancel: &CancellationToken,
) -> Result<Option<Vec<Submodule>>> {
    let git = open_copy(dir, cancel).await?;
    let head = git.line(&["rev-parse", "--verify", "HEAD"]).await?;
    if head != commit || changes(&git).await? > 0 {
        return Ok(None);
    }
    list(&git).await.map(Some)
}

fn in_dir(dir: &Path, submodules: Vec<Submodule>) -> Vec<(PathBuf, Submodule)> {
    let place = |submodule: Submodule| (dir.join(&submodule.path), submodule);
    submodules.into_iter().map(place).collect()
}
