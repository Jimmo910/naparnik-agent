//! Detached worktrees for code agents. Use a private session directory outside the
//! repository as parent. Keep the id for explicit recovery after a crash.
//! Like all linked Git worktrees these share repository metadata, including refs.
//!
//! [`Closed`] in the functions here: directories that no Git is taken from, nor the settings of a
//! repository outside of a `.git`. The project and the directory of the copies are closed anyway.
mod cleanup;
mod git;
mod litter;
pub mod named;
mod staging;
mod submodules;
#[cfg(test)]
mod tests;

use crate::git_program::ProgramError;
use crate::git_settings::SettingsError;
pub use cleanup::{remove_orphan, without_git};
use git::{Git, Program, Step};
pub use litter::Litter;
pub use staging::{Directories, Staging};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub type Result<T> = std::result::Result<T, Error>;

/// Held while Git changes the registrations of worktrees: `add`, `list` and `remove` read the files
/// of all of them and fail on one that another Git is just writing.
static REGISTRATIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Program(#[from] ProgramError),
    #[error("not a Git repository")]
    NotRepository,
    /// The directory as in [`crate::git_dirs::Refusal::Untrusted`].
    #[error(
        "Git does not trust the repository because its directory belongs to another user. Tell the \
         user: only if they trust it, they can add this directory to safe.directory in their global \
         Git settings: {}",
        .0.display()
    )]
    Untrusted(PathBuf),
    #[error("bare Git repository")]
    Bare,
    #[error("repository has no commits")]
    NoCommits,
    #[error("worktree ownership check failed")]
    Ownership,
    #[error("the copy was removed but its Git registration remains: {0}")]
    Registration(#[source] std::io::Error),
    /// Something else has the place of a named copy.
    #[error("{} is in the way", .0.display())]
    Taken(PathBuf),
    /// Something else has the branch of a named copy.
    #[error("branch {0} exists")]
    Branch(String),
    /// The making of a named copy was interrupted, and files of the user are in it.
    #[error("{} is not complete and holds files that are not in its commit", .0.display())]
    Unfinished(PathBuf),
    /// Work appeared in a named copy that was to be removed.
    #[error("the copy has changed")]
    Changed,
    /// Git skipped part of a named copy while looking for work.
    #[error("Git could not open directories in the copy: {0}")]
    Unreadable(Directories),
    /// A failed listing can also have directory warnings.
    #[error("Git could not open directories in the copy: {dirs}. {cause}")]
    WalkFailed { dirs: Directories, cause: String },
    /// Without its reflog the commits left behind in a named copy cannot be seen.
    #[error("the copy has no reflog")]
    NoReflog,
    /// A partial clone without the objects needed; nothing is fetched.
    #[error("objects are missing in the partial clone")]
    MissingObjects,
    #[error("git cancelled")]
    Cancelled,
    #[error("git timed out after {0:?}")]
    Timeout(Duration),
    #[error("checking included Git settings timed out after {0:?}")]
    IncludeTimeout(Duration),
    #[error("checking the repository timed out after {0:?}")]
    CheckTimeout(Duration),
    #[error("removing the copy timed out after {0:?}")]
    RemovalTimeout(Duration),
    #[error("git apply may have written some files: {0}")]
    ApplyFailed(#[source] Box<Error>),
    /// Git could not be kept from starting the programs its settings name.
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// The saved list of the directories that commands could write is not readable. Without it no Git
    /// is started for the copies beside it.
    #[error(
        "the file with the list of directories that were open to commands cannot be read ({error}). \
         Tell the user to start a new session: {}",
        .file.display()
    )]
    Roots { file: PathBuf, error: String },
    #[error("git: {0}")]
    Git(String),
    /// Git would put the files of a patch there, not into the top they were checked in.
    #[error("git takes {} as the top of the repository", .0.display())]
    OtherTop(PathBuf),
    #[error("patch does not apply: {0}")]
    Conflict(String),
    /// Git reported success, but not all of the patch is in the project.
    #[error("only a part of the patch was applied: {0}")]
    Partial(String),
    /// Git has written the files of the patch, but could not be asked whether all of them are there.
    #[error("the patch is in the project, but it was not verified: {0}")]
    Unverified(Box<Error>),
    /// Files may have been moved into the place of a submodule. The patch would delete the old
    /// ones and cannot carry the new ones.
    #[error("the patch deletes files, but these in the place of a submodule cannot be in it: {0}")]
    Stranded(String),
    /// The patch would put that file or link where the project has the submodule.
    #[error("a directory above the submodule {0} was replaced by a file or a link")]
    CutOff(String),
    /// Git could not stage the whole copy.
    #[error("{0}")]
    Staging(Box<Staging>),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Error {
    /// Says nothing about the repository (a slow network folder, a busy file): [`create`] may
    /// still work.
    pub fn is_inconclusive(&self) -> bool {
        matches!(
            self,
            Self::Timeout(_)
                | Self::IncludeTimeout(_)
                | Self::CheckTimeout(_)
                | Self::RemovalTimeout(_)
                | Self::Cancelled
                | Self::Io(_)
        )
    }
}

/// What is closed besides the project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Closed {
    /// Directories that sandboxed commands may write now.
    pub writable: Vec<PathBuf>,
    /// Those that they could write before, and the directory of the copies. They are closed too, but
    /// never the reason to accept a place ([`crate::git_place::check_temp`]).
    pub earlier: Vec<PathBuf>,
    /// What the project is a copy of; may be the project itself. The settings of the repository may
    /// be on its network drive.
    pub original: Option<PathBuf>,
    /// The data directory of the program, where the copies of all sessions are. No file in it may be
    /// included by the settings of a repository.
    pub data: PathBuf,
}

impl Closed {
    /// Adds `roots` to [`Self::earlier`].
    pub fn remember(&mut self, roots: &[PathBuf]) {
        for root in roots {
            if !self.earlier.contains(root) {
                self.earlier.push(root.clone());
            }
        }
    }

    /// [`Self::writable`] and [`Self::earlier`].
    pub(crate) fn roots(&self) -> Vec<PathBuf> {
        [self.writable.as_slice(), self.earlier.as_slice()].concat()
    }
}

#[derive(Debug)]
pub struct Worktree {
    root: PathBuf,
    project: PathBuf,
    source: PathBuf,
    /// With the directory of the copies.
    closed: Closed,
    id: String,
    base: String,
    pub untracked_count: usize,
    pub untracked_names: Vec<String>,
}

impl Worktree {
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn project(&self) -> &Path {
        &self.project
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn base(&self) -> &str {
        &self.base
    }

    /// What is closed when commands may write `writable` now. The directories of the creation stay
    /// closed.
    fn closed_now(&self, writable: &[PathBuf]) -> Closed {
        let mut closed = self.closed.clone();
        closed.remember(&self.closed.writable);
        closed.writable = writable.to_vec();
        closed
    }
}

#[derive(Debug)]
pub struct Patch {
    pub bytes: Vec<u8>,
    pub files: Vec<Change>,
    /// Submodules whose changes are not in the patch, `.gitmodules` with them when it differs, then
    /// the ordinary files in the place of a submodule.
    pub submodules: Vec<String>,
    /// New by-products of tools, which are not in the patch.
    pub litter: Litter,
}

/// Renames appear as deletion plus addition. Both counts are None for binary data.
#[derive(Debug)]
pub struct Change {
    pub path: String,
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

fn utf8(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| Error::Git("non-UTF-8 git output".into()))
}

fn fields(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split(|&b| b == 0).filter(|field| !field.is_empty())
}

// Even stash create can refresh the caller's index. Use a byte copy for both
// snapshotting and staging, including when the caller itself is a linked worktree.
// The copy keeps the time of the original: Git compares the content of files that are not older
// than the index. With a later time an edit of the same length made in the tick of the index would
// be taken for no change.
async fn copy_index(git: &mut Git<'_>) -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let path = git.line(&["rev-parse", "--git-path", "index"]).await?;
    let index = dir.path().join("index");
    let mut original = fs::File::open(git.root.join(path))?;
    let mut copy = fs::File::create(&index)?;
    std::io::copy(&mut original, &mut copy)?;
    copy.set_modified(original.metadata()?.modified()?)?;
    git.index = Some(index);
    Ok(dir)
}

const PREFIX: &str = "naparnik-";

/// How long [`check`] may take: it runs before a message and a question.
const CHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// `closed` with the directory of the copies.
fn closed_with(parent_dir: &Path, closed: &Closed) -> Closed {
    let mut closed = closed.clone();
    closed.remember(&[parent_dir.to_owned()]);
    closed
}

/// The repository of a project that [`create`] can copy.
struct Source<'a> {
    git: Git<'a>,
    /// The project below the top of the repository.
    relative: PathBuf,
    head: String,
    closed: Closed,
}

impl<'a> Source<'a> {
    async fn open(
        project_root: &Path,
        parent_dir: &Path,
        closed: &Closed,
        cancel: &'a CancellationToken,
    ) -> Result<Self> {
        let closed = closed_with(parent_dir, closed);
        let program = git::program(project_root, &closed)?;
        let git = Git::open(&program, project_root, cancel).await?;
        let top = git.root.canonicalize()?;
        let relative = project_root
            .canonicalize()?
            .strip_prefix(&top)
            .map_err(|_| Error::NotRepository)?
            .to_owned();
        // The directory itself may not be made yet.
        let mut parents = parent_dir.ancestors();
        if parents
            .find_map(|dir| dir.canonicalize().ok())
            .is_some_and(|dir| dir.starts_with(&top))
        {
            return Err(Error::Ownership);
        }
        let head = match git.line(&["rev-parse", "--verify", "HEAD"]).await {
            Err(Error::Git(_)) => return Err(Error::NoCommits),
            other => other?,
        };
        Ok(Self {
            git,
            relative,
            head,
            closed,
        })
    }
}

/// Whether [`create`] would find a repository it can copy into `parent_dir`. Changes nothing.
pub async fn check(project_root: &Path, parent_dir: &Path, closed: &Closed) -> Result<()> {
    let cancel = CancellationToken::new();
    let source = Source::open(project_root, parent_dir, closed, &cancel);
    let source = tokio::time::timeout(CHECK_TIMEOUT, source).await;
    source
        .map_err(|_| Error::CheckTimeout(CHECK_TIMEOUT))?
        .map(|_| ())
}

/// Snapshot the tracked working state, leaving untracked files in the original.
pub async fn create(
    project_root: &Path,
    parent_dir: &Path,
    closed: &Closed,
    cancel: &CancellationToken,
) -> Result<Worktree> {
    let Source {
        mut git,
        relative,
        head,
        closed,
    } = Source::open(project_root, parent_dir, closed, cancel).await?;
    let _index = copy_index(&mut git).await?;
    let others = git
        .run(&["ls-files", "--others", "--exclude-standard", "-z"])
        .await?;
    let untracked_count = fields(&others).count();
    let untracked_names = fields(&others)
        .take(10)
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .collect();
    submodules::pass_by(&git).await?;
    let stash = git.line(&["stash", "create"]).await?;
    let base = if stash.is_empty() { head } else { stash };
    git.index = None;
    let mut builder = tempfile::Builder::new();
    builder.prefix(PREFIX).rand_bytes(16);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir_in(std::path::absolute(parent_dir)?)?;
    let path = dir.path().to_str().ok_or(Error::Ownership)?;
    let id = dir
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Error::Ownership)?
        .to_owned();
    if let Err(err) = check_out(&git, path, &id, &base, cancel).await {
        // An interrupted Git can leave a locked registration even without a checkout.
        drop(dir);
        let cleanup = CancellationToken::new();
        let _ = remove_stale(&git.root, parent_dir, &id, &closed, &cleanup).await;
        return Err(err);
    }
    let root = dir.keep();
    let wt = Worktree {
        project: root.join(&relative),
        root,
        source: git.root,
        closed,
        id,
        base,
        untracked_count,
        untracked_names,
    };
    if let Err(error) = make_project(&wt.root, &relative) {
        remove(&wt, &wt.closed.writable, &CancellationToken::new()).await?;
        return Err(error.into());
    }
    Ok(wt)
}

/// Registers the copy `id` at `path`, locked with its id, and writes the files of `base` into it. That
/// is done by a Git opened in the copy: a part of the settings may hold only there, and
/// [`Git::open`] looks at those that hold.
async fn check_out(
    git: &Git<'_>,
    path: &str,
    id: &str,
    base: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    let add = ["worktree", "add", "--no-checkout", "--detach"];
    let locked = ["--lock", "--reason", id, path, base];
    {
        let _one_at_a_time = REGISTRATIONS.lock().await;
        git.run(&[add.as_slice(), &locked].concat()).await?;
    }
    let copy = Git::open_new(&git.program, Path::new(path), cancel).await?;
    copy.run(&["reset", "--hard", "--quiet"]).await.map(|_| ())
}

/// Git does not track empty directories or directories containing only local files: the project
/// `relative` to the top of the copy at `root` may be missing there.
fn make_project(root: &Path, relative: &Path) -> std::io::Result<()> {
    if relative.as_os_str().is_empty() {
        return Ok(());
    }
    cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())?.create_dir_all(relative)
}

/// Capture the final files regardless of intermediate agent commits or staging. Changes of
/// submodules and new by-products of tools are left out and named. `writable` comes from the
/// session at the time the patch is made.
pub async fn finish(
    wt: &Worktree,
    writable: &[PathBuf],
    cancel: &CancellationToken,
) -> Result<Patch> {
    let program = git::program(&wt.source, &wt.closed_now(writable))?;
    let mut git = Git::open(&program, &wt.root, cancel).await?;
    if git.root.canonicalize()? != wt.root.canonicalize()? {
        return Err(Error::Ownership);
    }
    let _index = copy_index(&mut git).await?;
    let known = submodules::stage_the_rest(&git).await?;
    let litter = litter::take_out(&git, &wt.base).await?;
    let left_out = submodules::left_out(&git, &wt.base, &known, cancel).await?;
    let others = left_out.pathspecs();
    let args = [
        "diff",
        "--cached",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-color",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        &wt.base,
    ];
    let diff = |form: &[&'static str]| {
        let others = others.iter().map(String::as_str);
        let options = args.iter().chain(form).copied();
        options.chain(others).collect::<Vec<&str>>()
    };
    let bytes = git.run(&diff(&["--binary"])).await?;
    let stats = git.run(&diff(&["--numstat", "-z"])).await?;
    let files = fields(&stats).map(change).collect::<Result<_>>()?;
    Ok(Patch {
        bytes,
        files,
        submodules: left_out.names(),
        litter,
    })
}

fn change(record: &[u8]) -> Result<Change> {
    let mut parts = utf8(record)?.splitn(3, '\t');
    let invalid = || Error::Git("invalid numstat".into());
    let mut count = || match parts.next() {
        Some("-") => Ok(None),
        Some(s) => s.parse().map(Some).map_err(|_| invalid()),
        None => Err(invalid()),
    };
    Ok(Change {
        added: count()?,
        removed: count()?,
        path: parts.next().ok_or_else(invalid)?.to_owned(),
    })
}

/// Whether `patch` fits into `top`, the top of the repository of `project_root` for the caller. The
/// files of a patch are checked by their place in it, so another top of Git is an error
/// ([`Error::OtherTop`]).
pub async fn check_apply(
    project_root: &Path,
    top: &Path,
    patch: &[u8],
    closed: &Closed,
    cancel: &CancellationToken,
) -> Result<()> {
    let program = git::program(project_root, closed)?;
    let git = Git::open_at(&program, project_root, top, cancel).await?;
    git.patch(patch, Step::Check).await
}

/// Always repeat the check, even if a preview succeeded. Never update the index.
/// Success means that the whole patch is in the project. `top` as for [`check_apply`].
pub async fn apply(
    project_root: &Path,
    top: &Path,
    patch: &[u8],
    closed: &Closed,
    cancel: &CancellationToken,
) -> Result<()> {
    let program = git::program(project_root, closed)?;
    let git = Git::open_at(&program, project_root, top, cancel).await?;
    for step in [Step::Check, Step::Apply] {
        git.patch(patch, step).await?;
    }
    verify(&program, project_root, top, patch, cancel).await
}

/// Whether all of an applied `patch` is there. Its files are new to the Git that applied it, so the
/// settings are looked at again.
async fn verify(
    program: &Program,
    project_root: &Path,
    top: &Path,
    patch: &[u8],
    cancel: &CancellationToken,
) -> Result<()> {
    let verified = match Git::open_at(program, project_root, top, cancel).await {
        Ok(git) => git.patch(patch, Step::Verify).await,
        Err(error) => Err(error),
    };
    verified.map_err(|error| match error {
        Error::Partial(_) => error,
        other => Error::Unverified(Box::new(other)),
    })
}

/// Check Git against the roots of creation and those writable at removal.
pub async fn remove(wt: &Worktree, writable: &[PathBuf], cancel: &CancellationToken) -> Result<()> {
    let parent = wt.root.parent().ok_or(Error::Ownership)?;
    let closed = wt.closed_now(writable);
    remove_stale(&wt.source, parent, &wt.id, &closed, cancel).await
}

/// The session owner creates this record beside the copy only after saving its work.
pub fn removal_record(root: &Path) -> PathBuf {
    root.with_extension("ready")
}

fn is_ready(root: &Path) -> bool {
    let record = removal_record(root).symlink_metadata();
    record.is_ok_and(|meta| meta.is_file())
}

fn is_copy_id(id: &str) -> bool {
    id.strip_prefix(PREFIX)
        .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Only remove an explicitly selected worktree with the original Git lock reason.
/// Never globally prune or unlock a worktree. A copy that Git has no registration of goes only with
/// its [`removal_record`].
pub async fn remove_stale(
    project_root: &Path,
    parent_dir: &Path,
    id: &str,
    closed: &Closed,
    cancel: &CancellationToken,
) -> Result<()> {
    if !is_copy_id(id) {
        return Err(Error::Ownership);
    }
    let program = git::program(project_root, &closed_with(parent_dir, closed))?;
    let opened = Git::open(&program, project_root, cancel).await;
    if let Err(error @ Error::Settings(_)) = opened {
        return cleanup::without_git(project_root, parent_dir, id, error, cancel).await;
    }
    let git = opened?;
    let parent = parent_dir.canonicalize()?;
    let root = parent.join(id);
    if is_ready(&root) && !root.join(".git").try_exists()? {
        return cleanup::without_git(project_root, &parent, id, Error::Ownership, cancel).await;
    }
    match root.symlink_metadata() {
        Ok(meta)
            if meta.is_dir()
                && root
                    .join(".git")
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file()) => {}
        // A crash or manual move can leave just the locked Git entry.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(Error::Ownership),
    }
    let one_at_a_time = REGISTRATIONS.lock().await;
    match registration(&git, &parent, id).await? {
        Some((path, about)) if about.contains(&format!("locked {id}")) => {
            git.run(&["worktree", "remove", "--force", "--force", &path])
                .await?;
            Ok(())
        }
        None if is_ready(&root) => {
            drop(one_at_a_time);
            cleanup::without_git(project_root, &parent, id, Error::Ownership, cancel).await
        }
        _ => Err(Error::Ownership),
    }
}

/// The worktree `name` in `parent` (canonical) as Git has registered it: its path and the lines
/// about it.
async fn registration(
    git: &Git<'_>,
    parent: &Path,
    name: &str,
) -> Result<Option<(String, Vec<String>)>> {
    let list = git.run(&["worktree", "list", "--porcelain", "-z"]).await?;
    let found = utf8(&list)?.split("\0\0").find_map(|record| {
        let mut lines = record.split('\0');
        let path = lines.next()?.strip_prefix("worktree ")?;
        let place = Path::new(path);
        let here = place.file_name() == Some(name.as_ref())
            && place.parent()?.canonicalize().ok()? == parent;
        here.then(|| (path.to_owned(), lines.map(str::to_owned).collect()))
    });
    Ok(found)
}
