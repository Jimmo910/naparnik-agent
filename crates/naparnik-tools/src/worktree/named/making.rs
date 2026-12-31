//! Making a named copy, and what an interrupted start left of one. A mark lies beside the copy
//! while it is being made: with it a half-made copy is told from one that somebody works in.

use std::fs;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::time::Duration;

use naparnik_core::session::SessionLock;
use tokio_util::sync::CancellationToken;

use super::partial::Files;
use super::{Git, Named, Program, TIMEOUT, open_unfinished, reference, tip};
use crate::worktree::{Error, REGISTRATIONS, Result, fields, make_project, registration, utf8};

/// Git that was cancelled dies in the background.
const GIT_ENDS: Duration = Duration::from_millis(300);

/// One budget for all checks before removing an interrupted checkout.
const CLEANUP_CHECK: Duration = Duration::from_secs(30);

/// The mark of the copy `name` at `root`; no copy has a name with a dot in front.
pub(super) fn mark(root: &Path, name: &str) -> PathBuf {
    root.with_file_name(format!(".{name}.making"))
}

/// What the mark says: the commit of the branch that is made for the copy; empty for a branch
/// that was there before.
pub(super) fn begun(mark: &Path) -> Result<Option<String>> {
    match fs::read_to_string(mark) {
        Ok(base) => Ok(Some(base)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[derive(Clone, Copy)]
enum Cleanup {
    Restart,
    Interrupted(Duration),
}

enum Registration {
    Missing,
    Unlocked,
    Initializing,
}

/// Whether the half-made copy at `root` holds nothing but files of its commit.
pub(super) async fn untouched(program: &Program, root: &Path) -> bool {
    safe_to_remove(program, root, Cleanup::Restart).await
}

async fn safe_to_remove(program: &Program, root: &Path, cleanup: Cleanup) -> bool {
    match no_checkout_files(root, cleanup) {
        Ok(true) => true,
        Ok(false) => check_files(program, root).await.unwrap_or(false),
        Err(_) => false,
    }
}

/// Git may reject a path before writing any file. In that case read-tree would reject it
/// too, but a complete listing can show that only the registration file is there.
fn no_checkout_files(root: &Path, cleanup: Cleanup) -> std::io::Result<bool> {
    let mut entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    let Some(first) = entries.next().transpose()? else {
        return Ok(true);
    };
    Ok(matches!(cleanup, Cleanup::Interrupted(_))
        && first.file_name() == ".git"
        && first.file_type()?.is_file()
        && entries.next().is_none())
}

/// Git writes the index after the files: they are compared by an index made for that.
async fn check_files(program: &Program, root: &Path) -> Result<bool> {
    let cancel = CancellationToken::new();
    let mut git = open_unfinished(program, root, &cancel).await?;
    // Status below cannot see work inside an initialized submodule.
    let own_dir = git.line(&["rev-parse", "--absolute-git-dir"]).await?;
    if Path::new(&own_dir).join("modules").try_exists()? {
        return Ok(false);
    }
    // A user may have staged a version no longer in the working file, or reset a commit.
    let staged = [
        "diff",
        "--cached",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--diff-filter=d",
        "--name-only",
        "HEAD",
    ];
    if !git.run(&staged).await?.is_empty() {
        return Ok(false);
    }
    // Both callers checked the registered branch. Older Git first logs HEAD at the
    // end of reset, so a new checkout can have files before it has any HEAD log.
    let log = match git.reflog("HEAD").await {
        Err(Error::NoReflog) => Vec::new(),
        other => other?,
    };
    let count = [
        "rev-list",
        "--count",
        "--stdin",
        "--not",
        "HEAD",
        "--branches",
        "--remotes",
    ];
    if git.fed(&count, &log).await? != b"0\n" {
        return Ok(false);
    }
    let dir = tempfile::tempdir()?;
    git.index = Some(dir.path().join("index"));
    git.run(&["read-tree", "HEAD"]).await?;
    matches_index(&git).await
}

#[cfg(unix)]
fn tracks_modes(root: &Path) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;

    // The mark is created without execute permission, outside a recursive chmod of the copy.
    let name = root.file_name().and_then(|name| name.to_str());
    let marker = mark(root, name.ok_or(Error::Ownership)?).symlink_metadata()?;
    let registration = root.join(".git").symlink_metadata()?;
    if !marker.is_file() || !registration.is_file() {
        return Err(Error::Ownership);
    }
    Ok(marker.permissions().mode() & registration.permissions().mode() & 0o100 == 0)
}

async fn matches_index(git: &Git<'_>) -> Result<bool> {
    #[cfg(unix)]
    let compare_modes = tracks_modes(&git.root)?;
    #[cfg(not(unix))]
    let compare_modes = false;
    let mut args = vec!["-c", "status.showStash=false"];
    if compare_modes {
        args.extend(["-c", "core.filemode=true"]);
    }
    args.extend([
        "status",
        "--porcelain=v2",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignored",
        "--ignore-submodules=dirty",
    ]);
    let found = git.walk(&args).await?;
    for entry in fields(&found) {
        if entry.starts_with(b"1 .D ") {
            continue;
        }
        let Some(path) = modified_file(entry, compare_modes) else {
            return Ok(false);
        };
        if !matches_checkout(git, utf8(path)?).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Ordinary porcelain v2 record after XY: sub, mH, mI, mW, hH, hI, path.
/// Only a content change can be the prefix of an interrupted checkout.
fn modified_file(entry: &[u8], compare_modes: bool) -> Option<&[u8]> {
    let fields = entry.strip_prefix(b"1 .M ")?;
    let mut parts = fields.splitn(7, |&b| b == b' ');
    let index_mode = parts.nth(2)?;
    let worktree_mode = parts.next()?;
    if compare_modes && index_mode != worktree_mode {
        return None;
    }
    parts.nth(2)
}

/// A checkout can stop at any byte. Even a complete file can appear modified when
/// the blob predates the repository's line ending rules.
async fn matches_checkout(git: &Git<'_>, path: &str) -> Result<bool> {
    let file = git.root.join(path);
    let meta = file.symlink_metadata()?;
    if !meta.is_file() {
        return Ok(false);
    }
    if meta.len() == 0 {
        return Ok(true);
    }
    let object = format!("HEAD:{path}");
    let expected = git.run(&["cat-file", "--filters", &object]).await?;
    if meta.len() > expected.len() as u64 {
        return Ok(false);
    }
    let written = tokio::task::spawn_blocking(move || fs::read(file))
        .await
        .map_err(std::io::Error::other)??;
    Ok(expected.starts_with(&written))
}

impl Named {
    /// Makes the copy unless it is there. `stop` (Ctrl+C) interrupts it; like a failure it leaves
    /// nothing, or the mark for the next start.
    pub async fn make(&self, stop: impl Future<Output = ()>) -> Result<()> {
        self.make_with_report(stop).await.map(|_| ())
    }

    /// Like [`Self::make`], returning the commit checked out if a saved branch was reused.
    pub async fn make_with_report(&self, stop: impl Future<Output = ()>) -> Result<Option<String>> {
        self.make_with_limit(stop, CLEANUP_CHECK).await
    }

    pub(in crate::worktree) async fn make_with_limit(
        &self,
        stop: impl Future<Output = ()>,
        limit: Duration,
    ) -> Result<Option<String>> {
        if self.exists {
            make_project(&self.root, &self.relative)?;
            return Ok(None);
        }
        let reuse = self.clear(Cleanup::Restart).await?;
        let cancel = CancellationToken::new();
        let made = {
            let mut making = pin!(self.create(&cancel, reuse));
            tokio::select! {
                biased;
                () = stop => {
                    cancel.cancel();
                    let _ = making.await;
                    tokio::time::sleep(GIT_ENDS).await;
                    Err(Error::Cancelled)
                }
                made = &mut making => made,
            }
        };
        let made = match made {
            Ok(commit) => self.remove_mark().await.map(|()| commit),
            Err(error) => Err(error),
        };
        if made.is_err() {
            let _ = self.clear(Cleanup::Interrupted(limit)).await;
        }
        made
    }

    async fn write_mark(&self, base: &str) -> Result<()> {
        let (mark, base) = (self.mark.clone(), base.to_owned());
        tokio::task::spawn_blocking(move || fs::write(mark, base))
            .await
            .map_err(std::io::Error::other)??;
        Ok(())
    }

    async fn remove_mark(&self) -> Result<()> {
        let mark = self.mark.clone();
        tokio::task::spawn_blocking(move || fs::remove_file(mark))
            .await
            .map_err(std::io::Error::other)??;
        Ok(())
    }

    /// Only the checkout can be cancelled: of the short steps before it one has to know whether
    /// they were done.
    async fn create(&self, cancel: &CancellationToken, reuse: bool) -> Result<Option<String>> {
        let to_the_end = CancellationToken::new();
        let git = self.source(&to_the_end).await?;
        let head = self.head.as_str();
        self.write_mark(if reuse { "" } else { head }).await?;
        if !reuse {
            let name = reference(&self.branch);
            // The empty old value: only if there is no such branch.
            let made = git.run(&["update-ref", &name, head, ""]).await;
            if matches!(made, Err(Error::Git(_))) {
                // Somebody else has just made it, and it is not to be deleted.
                self.remove_mark().await?;
            }
            made?;
        }
        self.register(&git).await?;
        let mut copy = Git::open_new(&git.program, &self.root, cancel).await?;
        copy.timeout = TIMEOUT;
        copy.run(&["reset", "--hard", "--quiet"]).await?;
        make_project(&self.root, &self.relative)?;
        if reuse {
            return copy
                .line(&["rev-parse", "--verify", "HEAD"])
                .await
                .map(Some);
        }
        Ok(None)
    }

    /// `--force`: also in place of a registration whose directory is gone.
    async fn register(&self, git: &Git<'_>) -> Result<()> {
        let mut args = vec!["worktree", "add", "--force", "--no-checkout"];
        args.extend([self.path()?, self.branch.as_str()]);
        let _one_at_a_time = REGISTRATIONS.lock().await;
        git.run(&args).await.map(|_| ())
    }

    /// Git marks its own unfinished registration with the reason "initializing".
    async fn removable_registration(&self, git: &Git<'_>) -> Result<Registration> {
        let parent = self.root.parent().ok_or(Error::Ownership)?;
        let name = self.root.file_name().and_then(|name| name.to_str());
        let name = name.ok_or(Error::Ownership)?;
        let registered = registration(git, &parent.canonicalize()?, name).await?;
        let Some((_, about)) = registered else {
            return Ok(Registration::Missing);
        };
        let branch = format!("branch {}", reference(&self.branch));
        if !about.contains(&branch) {
            return Err(Error::Unfinished(self.root.clone()));
        }
        match about.iter().find(|line| line.starts_with("locked")) {
            None => Ok(Registration::Unlocked),
            Some(line) if line == "locked initializing" => Ok(Registration::Initializing),
            Some(_) => Err(Error::Unfinished(self.root.clone())),
        }
    }

    /// Keep the lock across the check and the removal, even for an absent directory.
    async fn check_removal<'a>(
        &self,
        cleanup: Cleanup,
        cancel: &'a CancellationToken,
    ) -> Result<(SessionLock, Git<'a>, Option<Files>)> {
        let removing = self.lock_removal().await?;
        let git = self.source(cancel).await?;
        if matches!(
            self.removable_registration(&git).await?,
            Registration::Missing
        ) {
            return Ok((removing, git, None));
        }
        let files = Files::list(&self.root).await?;
        if !safe_to_remove(&git.program, &self.root, cleanup).await {
            return Err(Error::Unfinished(self.root.clone()));
        }
        Ok((removing, git, Some(files)))
    }

    async fn remove_checked(&self, git: &Git<'_>, files: Files) -> Result<()> {
        files.remove(&self.root).await?;
        // Recheck the reason before unlocking. A user lock must stay in place.
        match self.removable_registration(git).await? {
            Registration::Missing => return Ok(()),
            Registration::Unlocked => {}
            Registration::Initializing => {
                let _one_at_a_time = REGISTRATIONS.lock().await;
                git.run(&["worktree", "unlock", self.path()?]).await?;
            }
        }
        // Only the registration remains. Git need not discard any worktree files.
        self.take_away(git).await
    }

    /// Returns whether to create the worktree on a branch that must survive cleanup.
    async fn clear(&self, cleanup: Cleanup) -> Result<bool> {
        let Some(base) = begun(&self.mark)? else {
            return Ok(self.has_branch);
        };
        let cancel = CancellationToken::new();
        let check = self.check_removal(cleanup, &cancel);
        // Never interrupt removal itself. On timeout the next start sees the original mark.
        let (_removing, git, files) = match cleanup {
            Cleanup::Restart => check.await,
            Cleanup::Interrupted(limit) => tokio::time::timeout(limit, check)
                .await
                .map_err(|_| Error::CheckTimeout(limit))?,
        }?;
        if let Some(files) = files {
            self.remove_checked(&git, files).await?;
        }
        if let Some(commit) = tip(&git, &self.branch).await? {
            if commit != base || !self.can_drop_branch(&git, &base).await? {
                // An empty mark identifies our branch even if the next checkout is interrupted.
                self.write_mark("").await?;
                return Ok(true);
            }
            self.delete_branch(&git, &base).await?;
        }
        self.remove_mark().await?;
        Ok(false)
    }

    /// Check the tip and the branch log against live refs, even if the directory has disappeared.
    pub(super) async fn can_drop_branch(&self, original: &Git<'_>, tip: &str) -> Result<bool> {
        let log = match original.reflog(&reference(&self.branch)).await {
            Err(Error::NoReflog) => Vec::new(),
            result => result?,
        };
        let own = format!("--exclude={}", self.branch);
        let mut args = vec!["rev-list", "--count", "--stdin", tip, "--not", "HEAD"];
        args.extend([own.as_str(), "--branches", "--remotes"]);
        Ok(original.fed(&args, &log).await? == b"0\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::tests::Repo;

    #[tokio::test]
    async fn a_new_ignored_file_after_the_cleanup_check_survives() {
        check_late_file("src dir/late.skip", Cleanup::Restart).await;
    }

    #[tokio::test]
    async fn interrupted_cleanup_restores_the_git_pointer_for_a_late_root_file() {
        check_late_file("late.skip", Cleanup::Interrupted(CLEANUP_CHECK)).await;
    }

    async fn check_late_file(path: &str, cleanup: Cleanup) {
        let repo = Repo::new();
        let copy = repo.named(&repo.root).await;
        copy.write_mark(&copy.head).await.unwrap();
        let cancel = CancellationToken::new();
        let registration = copy.root.join(".git");
        let pointer = fs::read(&registration).unwrap();
        let (_lock, git, files) = copy.check_removal(cleanup, &cancel).await.unwrap();
        let late = copy.root.join(path);
        fs::write(&late, "mine").unwrap();
        let result = copy.remove_checked(&git, files.unwrap()).await;
        assert!(matches!(result, Err(Error::Unfinished(_))));
        assert_eq!(fs::read(late).unwrap(), b"mine");
        assert!(registration.is_file() && copy.mark.is_file());
        assert_eq!(fs::read(registration).unwrap(), pointer);
    }
}
