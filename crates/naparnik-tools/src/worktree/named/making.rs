//! Making a named copy, and what an interrupted start left of one. A mark lies beside the copy
//! while it is being made: with it a half-made copy is told from one that somebody works in.

use std::fs;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::{Git, Named, Program, TIMEOUT, open_copy, reference, tip};
use crate::worktree::{Error, REGISTRATIONS, Result, fields, make_project, registration};

/// Git that was cancelled dies in the background.
const GIT_ENDS: Duration = Duration::from_millis(300);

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
    Interrupted,
}

/// Whether the half-made copy at `root` holds nothing but files of its commit.
pub(super) async fn untouched(program: &Program, root: &Path) -> bool {
    safe_to_remove(program, root, Cleanup::Restart).await
}

async fn safe_to_remove(program: &Program, root: &Path, cleanup: Cleanup) -> bool {
    match no_checkout_files(root, cleanup) {
        Ok(true) => true,
        Ok(false) => check_files(program, root, cleanup).await.unwrap_or(false),
        Err(_) => false,
    }
}

/// Git may reject a path before writing any file. In that case read-tree would reject it
/// too, but a complete listing can show that only the registration file is there.
fn no_checkout_files(root: &Path, cleanup: Cleanup) -> std::io::Result<bool> {
    let mut entries = fs::read_dir(root)?;
    let Some(first) = entries.next().transpose()? else {
        return Ok(true);
    };
    Ok(matches!(cleanup, Cleanup::Interrupted)
        && first.file_name() == ".git"
        && first.file_type()?.is_file()
        && entries.next().is_none())
}

/// Git writes the index after the files: they are compared by an index made for that.
async fn check_files(program: &Program, root: &Path, cleanup: Cleanup) -> Result<bool> {
    let cancel = CancellationToken::new();
    let mut git = open_copy(program, root, &cancel).await?;
    let dir = tempfile::tempdir()?;
    git.index = Some(dir.path().join("index"));
    git.run(&["read-tree", "HEAD"]).await?;
    let args = [
        "status",
        "--porcelain",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignored",
        "--ignore-submodules=dirty",
    ];
    let found = git.walk(&args).await?;
    Ok(fields(&found).all(|entry| match cleanup {
        // On restart only files that were never written may differ.
        Cleanup::Restart => entry.starts_with(b" D "),
        // A cancelled checkout may itself have written part of a tracked file.
        Cleanup::Interrupted => !entry.starts_with(b"?? ") && !entry.starts_with(b"!! "),
    }))
}

impl Named {
    /// Makes the copy unless it is there. `stop` (Ctrl+C) interrupts it; like a failure it leaves
    /// nothing, or the mark for the next start.
    pub async fn make(&self, stop: impl Future<Output = ()>) -> Result<()> {
        if self.exists {
            return Ok(make_project(&self.root, &self.relative)?);
        }
        self.clear(Cleanup::Restart).await?;
        let cancel = CancellationToken::new();
        let mut made = {
            let mut making = pin!(self.create(&cancel));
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
        if made.is_ok() {
            made = fs::remove_file(&self.mark).map_err(Error::from);
        }
        if made.is_err() {
            let _ = self.clear(Cleanup::Interrupted).await;
        }
        made
    }

    /// Only the checkout can be cancelled: of the short steps before it one has to know whether
    /// they were done.
    async fn create(&self, cancel: &CancellationToken) -> Result<()> {
        let to_the_end = CancellationToken::new();
        let git = self.source(&to_the_end).await?;
        let head = self.head.as_str();
        fs::write(&self.mark, if self.has_branch { "" } else { head })?;
        if !self.has_branch {
            let name = reference(&self.branch);
            // The empty old value: only if there is no such branch.
            let made = git.run(&["update-ref", &name, head, ""]).await;
            if matches!(made, Err(Error::Git(_))) {
                // Somebody else has just made it, and it is not to be deleted.
                fs::remove_file(&self.mark)?;
            }
            made?;
        }
        self.register(&git).await?;
        let mut copy = Git::open_new(&git.program, &self.root, cancel).await?;
        copy.timeout = TIMEOUT;
        copy.run(&["reset", "--hard", "--quiet"]).await?;
        Ok(make_project(&self.root, &self.relative)?)
    }

    /// `--force`: also in place of a registration whose directory is gone.
    async fn register(&self, git: &Git<'_>) -> Result<()> {
        let mut args = vec!["worktree", "add", "--force", "--no-checkout"];
        args.extend([self.path()?, self.branch.as_str()]);
        let _one_at_a_time = REGISTRATIONS.lock().await;
        git.run(&args).await.map(|_| ())
    }

    /// Takes away what a start that did not come to its end has made; the mark goes last.
    async fn clear(&self, cleanup: Cleanup) -> Result<()> {
        let Some(base) = begun(&self.mark)? else {
            return Ok(());
        };
        let cancel = CancellationToken::new();
        let git = self.source(&cancel).await?;
        let parent = self.root.parent().ok_or(Error::Ownership)?;
        let name = self.root.file_name().and_then(|name| name.to_str());
        let name = name.ok_or(Error::Ownership)?;
        let registered = registration(&git, &parent.canonicalize()?, name).await?;
        if registered.is_some() {
            if !safe_to_remove(&git.program, &self.root, cleanup).await {
                return Err(Error::Unfinished(self.root.clone()));
            }
            // The second `--force` is for a copy that Git was still registering.
            self.take_away(&git, &["--force", "--force"]).await?;
        }
        if base.is_empty() {
            // The mark stays: it says that the branch without a copy is ours.
            return Ok(());
        }
        if tip(&git, &self.branch).await?.as_ref() == Some(&base) {
            self.delete_branch(&git, &base).await?;
        }
        Ok(fs::remove_file(&self.mark)?)
    }
}
