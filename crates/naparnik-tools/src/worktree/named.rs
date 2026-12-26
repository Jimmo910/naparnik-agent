//! The copy a whole session works in (`--worktree`): a worktree with a name and a branch of its
//! own, from `HEAD`. It outlives the session while it holds work of its own or ignored files;
//! nothing is merged, and no file in it is deleted here. The caller holds a lock for the name.

mod making;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::session::{LockError, SessionLock};
use tokio_util::sync::CancellationToken;

use super::git::{Git, Program, program};
use super::{Closed, Error, REGISTRATIONS, Result, Source, fields, registration, utf8};

/// Longer than for an agent's copy: a big dump on a slow disk, and nobody works meanwhile.
const TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// What Git keeps in the directory of a worktree while an operation is not finished.
const OPERATIONS: [&str; 7] = [
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "rebase-merge",
    "rebase-apply",
    "sequencer",
];

/// `name` can be a directory and the last part of a branch on every OS.
pub fn is_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    name.len() <= 64
        && name.chars().all(plain)
        && !name.starts_with(['-', '.'])
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.to_ascii_lowercase().ends_with(".lock")
        && !name.is_empty()
}

/// The branch of the copy `name`.
pub fn branch(name: &str) -> String {
    format!("naparnik/{name}")
}

/// A copy that is there already or can be made ([`Named::make`]).
#[derive(Debug)]
pub struct Named {
    root: PathBuf,
    /// The project below the top of the repository.
    relative: PathBuf,
    /// The original: the copy is made and removed from there, also by a session started in it.
    source: PathBuf,
    /// With the original and the directory of the copies.
    closed: Closed,
    branch: String,
    /// `HEAD` where the session was started.
    head: String,
    exists: bool,
    /// The branch is left from a copy whose directory is gone.
    has_branch: bool,
    /// Lies beside the copy while it is being made ([`making::begun`]).
    mark: PathBuf,
    /// Files a new copy gets, and uncommitted changes it does not get; 0 for one that exists.
    pub tracked: usize,
    pub uncommitted: usize,
}

/// The result after the worktree directory has gone.
#[derive(Debug, PartialEq, Eq)]
pub enum Removal {
    Complete,
    /// Git could not delete the branch, for example because it is in use.
    BranchLeft,
    /// No other branch or original HEAD protects this commit.
    LastBranch(String),
}

/// What a session leaves in its copy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Left {
    /// Changed and untracked files.
    pub files: usize,
    /// Commits that are on no other branch, local or remote.
    pub commits: usize,
    /// Files whose changes Git was told not to show (assume-unchanged, skip-worktree).
    pub hidden: usize,
    /// A merge, rebase, cherry-pick, revert or bisect is not finished.
    pub operation: bool,
    /// Git removes no copy with submodules unless forced to.
    pub submodules: bool,
    /// Ignored files, a directory of them as `name/`: Git would delete them with the copy.
    pub ignored: Vec<String>,
    /// The user locked the copy (`git worktree lock`): the reason, which may be empty.
    pub locked: Option<String>,
}

impl Left {
    pub fn is_nothing(&self) -> bool {
        *self == Self::default()
    }

    /// Ignored files and nothing else keep the copy.
    pub fn only_ignored(&self) -> bool {
        let ignored = self.ignored.clone();
        !ignored.is_empty()
            && *self
                == Self {
                    ignored,
                    ..Self::default()
                }
    }
}

/// Looks for the copy `name` in the existing directory `parent`; changes nothing. A directory or
/// a branch of that name that is not such a copy is an error. `start`: the project, in the
/// repository `original` or in a copy of it, whatever `closed` says about the original.
pub async fn find(
    start: &Path,
    original: &Path,
    parent: &Path,
    name: &str,
    closed: &Closed,
) -> Result<Named> {
    let cancel = CancellationToken::new();
    let closed = Closed {
        original: Some(original.to_owned()),
        ..closed.clone()
    };
    let source = Source::open(start, parent, &closed, &cancel).await?;
    let (git, branch) = (source.git, branch(name));
    let root = std::path::absolute(parent)?.join(name);
    let mark = making::mark(&root, name);
    let begun = making::begun(&mark)?;
    let registered = registration(&git, &parent.canonicalize()?, name).await?;
    let present = match root.symlink_metadata() {
        Ok(meta) if meta.is_dir() && registered.is_some() => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        _ => return Err(Error::Taken(root)),
    };
    let on_it = format!("branch refs/heads/{branch}");
    let own = registered.is_some_and(|(_, about)| about.contains(&on_it));
    let exists = present && begun.is_none();
    if present && !exists && !(own && making::untouched(&git.program, &root).await) {
        return Err(Error::Unfinished(root));
    }
    let tip = tip(&git, &branch).await?;
    // The branch an interrupted start made is made anew too, unless it has moved.
    let has_branch = tip.is_some() && tip != begun;
    let ours = own || begun.is_some_and(|base| base.is_empty());
    if has_branch && !exists && !ours {
        return Err(Error::Branch(branch));
    }
    let (tracked, uncommitted) = if exists {
        (0, 0)
    } else {
        let tracked = git.run(&["ls-files", "-z"]).await?;
        (fields(&tracked).count(), changes(&git).await?)
    };
    Ok(Named {
        root,
        relative: source.relative,
        source: original.to_owned(),
        closed: source.closed,
        branch,
        head: source.head,
        exists,
        has_branch,
        mark,
        tracked,
        uncommitted,
    })
}

fn reference(branch: &str) -> String {
    format!("refs/heads/{branch}")
}

/// The commit of a branch; `None`: there is no such branch.
async fn tip(git: &Git<'_>, branch: &str) -> Result<Option<String>> {
    let name = reference(branch);
    let format = "--format=%(refname) %(objectname)";
    // The name also stands for everything below it.
    let found = git.line(&["for-each-ref", format, &name]).await?;
    let mut lines = found.lines();
    let commit = lines.find_map(|line| line.strip_prefix(&name)?.strip_prefix(' '));
    Ok(commit.map(str::to_owned))
}

/// Git does not look into submodules: it would run by their settings.
pub(super) const STATUS: [&str; 6] = [
    "status",
    "--porcelain",
    "-z",
    "--no-renames",
    "--untracked-files=all",
    "--ignore-submodules=dirty",
];

/// Changed and untracked files outside the end-of-session removal checks.
pub(super) async fn changes(git: &Git<'_>) -> Result<usize> {
    Ok(fields(&git.run(&STATUS).await?).count())
}

/// The worktree at `root`, and no other repository around it, with the Git of the original.
pub(super) async fn open_copy<'a>(
    program: &Program,
    root: &Path,
    cancel: &'a CancellationToken,
) -> Result<Git<'a>> {
    let git = Git::open(program, root, cancel).await?;
    if git.root.canonicalize()? != root.canonicalize()? {
        return Err(Error::Ownership);
    }
    Ok(git)
}

/// A temporary index has no file times, so checking the copy can read the whole checkout.
pub(super) async fn open_unfinished<'a>(
    program: &Program,
    root: &Path,
    cancel: &'a CancellationToken,
) -> Result<Git<'a>> {
    let mut git = open_copy(program, root, cancel).await?;
    git.timeout = TIMEOUT;
    Ok(git)
}

/// Whether Git does not show the changes of a file, by its line of `ls-files -v --stage`: a small
/// letter is assume-unchanged, `S` skip-worktree. Without the file (a sparse checkout) nothing can
/// be lost.
pub(super) fn is_hidden(root: &Path, line: &[u8]) -> bool {
    let tag = line.first().copied().unwrap_or_default();
    if tag != b'S' {
        return tag.is_ascii_lowercase();
    }
    let path = line.splitn(2, |&b| b == b'\t').nth(1);
    let path = path.and_then(|path| utf8(path).ok());
    path.is_none_or(|path| {
        let meta = root.join(path).symlink_metadata();
        !meta.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

/// By a line of `ls-files -v --stage`.
pub(super) fn is_submodule(line: &[u8]) -> bool {
    line.get(2..)
        .is_some_and(|mode| mode.starts_with(b"160000 "))
}

/// The ignored files of the copy; a directory of nothing but them is one entry.
async fn ignored(git: &Git<'_>) -> Result<Vec<String>> {
    let args = [
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
        "-z",
    ];
    let names = git.walk(&args).await?;
    let names = fields(&names).map(|name| String::from_utf8_lossy(name).into_owned());
    Ok(names.collect())
}

/// The reason of `git worktree lock` for the worktree with the Git directory `own_dir`.
fn lock_reason(own_dir: &Path) -> Result<Option<String>> {
    match fs::read_to_string(own_dir.join("locked")) {
        Ok(reason) => Ok(Some(reason.trim().to_owned())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Whether the original still records a starting point after an amend or rebase.
async fn logged_in_original(original: &Git<'_>, base: &str) -> Result<bool> {
    match original.reflog("HEAD").await {
        Ok(log) => Ok(utf8(&log)?.lines().any(|commit| commit == base)),
        Err(Error::NoReflog) => Ok(false),
        Err(error) => Err(error),
    }
}

impl Named {
    /// Both a session ending and an abandoned checkout can drop a branch. Never let
    /// two removals rely on each other's branch, even when their copy names differ.
    async fn lock_removal(&self) -> Result<SessionLock> {
        let parent = self.root.parent().ok_or(Error::Ownership)?;
        let path = parent.join(".remove");
        let acquire = async {
            loop {
                match SessionLock::acquire(&path) {
                    Ok(lock) => return Ok(lock),
                    Err(LockError::Io { source, .. }) => return Err(Error::Io(source)),
                    Err(LockError::Held { .. }) => {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), acquire)
            .await
            .map_err(|_| Error::RemovalBusy)?
    }

    /// Closes `roots`, the write roots of a session that has ended, to the last look and the removal.
    pub fn remember(&mut self, roots: &[PathBuf]) {
        self.closed.remember(roots);
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory of the copy that the session was started in.
    pub fn project(&self) -> PathBuf {
        self.root.join(&self.relative)
    }

    pub fn branch(&self) -> &str {
        &self.branch
    }

    pub fn exists(&self) -> bool {
        self.exists
    }

    async fn source<'a>(&self, cancel: &'a CancellationToken) -> Result<Git<'a>> {
        let program = program(&self.source, &self.closed)?;
        let mut git = Git::open(&program, &self.source, cancel).await?;
        git.timeout = TIMEOUT;
        Ok(git)
    }

    fn path(&self) -> Result<&str> {
        self.root.to_str().ok_or(Error::Ownership)
    }

    async fn take_away(&self, git: &Git<'_>, force: &[&str]) -> Result<()> {
        let mut args = vec!["worktree", "remove"];
        args.extend(force);
        args.push(self.path()?);
        let _one_at_a_time = REGISTRATIONS.lock().await;
        git.run(&args).await.map(|_| ())
    }

    /// Deletes the branch if it is still at `commit` and no other worktree is on it.
    async fn delete_branch(&self, git: &Git<'_>, commit: &str) -> Result<()> {
        let name = reference(&self.branch);
        let on_it = format!("branch {name}");
        let _one_at_a_time = REGISTRATIONS.lock().await;
        let list = git.run(&["worktree", "list", "--porcelain", "-z"]).await?;
        if fields(&list).any(|line| line == on_it.as_bytes()) {
            return Err(Error::Branch(self.branch.clone()));
        }
        let args = ["update-ref", "--no-deref", "-d", &name, commit];
        git.run(&args).await.map(|_| ())
    }

    /// The work in the copy that would be lost with it.
    pub async fn left(&self) -> Result<Left> {
        self.look().await.map(|(left, _)| left)
    }

    /// [`Self::left`] with the commit of the branch.
    async fn look(&self) -> Result<(Left, Option<String>)> {
        let cancel = CancellationToken::new();
        let program = program(&self.source, &self.closed)?;
        let git = open_copy(&program, &self.root, &cancel).await?;
        let own_dir = git.line(&["rev-parse", "--absolute-git-dir"]).await?;
        let own_dir = Path::new(&own_dir);
        let index = git.run(&["ls-files", "-v", "--stage", "-z"]).await?;
        let tip = tip(&git, &self.branch).await?;
        let hidden = fields(&index).filter(|line| is_hidden(&git.root, line));
        let left = Left {
            files: fields(&git.walk(&STATUS).await?).count(),
            commits: self.commits(&git, tip.as_deref()).await?,
            hidden: hidden.count(),
            operation: OPERATIONS.iter().any(|name| own_dir.join(name).exists()),
            submodules: own_dir.join("modules").is_dir() || fields(&index).any(is_submodule),
            ignored: ignored(&git).await?,
            locked: lock_reason(own_dir)?,
        };
        Ok((left, tip))
    }

    /// Branches are covered by rev-list. A detached starting commit can also be held by
    /// the original or another worktree. Never count this copy's own HEAD as a second one.
    async fn base_checked_out_elsewhere(&self, git: &Git<'_>) -> Result<bool> {
        let here = self.root.canonicalize()?;
        let head = format!("HEAD {}", self.head);
        let _one_at_a_time = REGISTRATIONS.lock().await;
        let list = git.run(&["worktree", "list", "--porcelain", "-z"]).await?;
        Ok(utf8(&list)?.split("\0\0").any(|record| {
            let mut lines = record.split('\0');
            let Some(path) = lines.next().and_then(|line| line.strip_prefix("worktree ")) else {
                return false;
            };
            lines.any(|line| line == head)
                && Path::new(path).canonicalize().is_ok_and(|dir| dir != here)
        }))
    }

    /// The commits of the copy that no other branch has, also those that only a reflog of the
    /// copy still knows (a detached `HEAD` left behind, `reset --hard`).
    async fn commits(&self, git: &Git<'_>, tip: Option<&str>) -> Result<usize> {
        let mut logged = git.reflog("HEAD").await?;
        if tip.is_some() {
            logged.extend(git.reflog(&reference(&self.branch)).await?);
        }
        let own = format!("--exclude={}", self.branch);
        // The reflogs may be too long for the command line.
        let mut args = vec!["rev-list", "--count", "--stdin", "HEAD"];
        args.extend(tip);
        args.push("--not");
        if !self.exists && !self.has_branch && self.base_held(git, tip).await? {
            args.push(&self.head);
        }
        args.extend([own.as_str(), "--branches", "--remotes"]);
        let count = git.fed(&args, &logged).await?;
        utf8(&count)?
            .trim()
            .parse()
            .map_err(|_| Error::Git("invalid rev-list".into()))
    }

    async fn base_held(&self, git: &Git<'_>, tip: Option<&str>) -> Result<bool> {
        if self.base_checked_out_elsewhere(git).await? {
            return Ok(true);
        }
        // A log is enough to release the directory only if we can leave the
        // starting commit on its branch. A reset in the copy can break that link.
        if tip != Some(self.head.as_str()) {
            return Ok(false);
        }
        let cancel = CancellationToken::new();
        logged_in_original(&self.source(&cancel).await?, &self.head).await
    }

    /// Removes the copy and its branch: only after [`Self::left`] found nothing. It looks again,
    /// since work may have appeared. No file is deleted here: `git worktree remove` without
    /// `--force` does it and refuses a copy with changes. `false`: the branch is still there.
    pub async fn remove(&self) -> Result<bool> {
        Ok(self.remove_with_report().await? == Removal::Complete)
    }

    /// Like [`Self::remove`], with the reason for keeping the branch.
    pub async fn remove_with_report(&self) -> Result<Removal> {
        let _removing = self.lock_removal().await?;
        let (left, tip) = self.look().await?;
        if !left.is_nothing() {
            return Err(Error::Changed);
        }
        let cancel = CancellationToken::new();
        let git = self.source(&cancel).await?;
        // A reflog can expire. Check the live refs under the same lock as on restart.
        let keep = match &tip {
            Some(commit) => !self.can_drop_branch(&git, commit).await?,
            None => false,
        };
        self.take_away(&git, &[]).await?;
        Ok(match tip {
            Some(commit) if keep => Removal::LastBranch(commit),
            Some(tip) if self.delete_branch(&git, &tip).await.is_err() => Removal::BranchLeft,
            _ => Removal::Complete,
        })
    }
}
