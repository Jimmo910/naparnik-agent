use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use super::{Closed, Error, Patch, Result, Worktree, fields, git};
use crate::git_program::ProgramError;
use naparnik_core::config::find_project_root;

// The functions without other directories that no Git is taken from. A patch goes into the directory
// with the `.git`.

async fn check(project: &Path, parent: &Path) -> Result<()> {
    super::check(project, parent, &Closed::default()).await
}

async fn create(project: &Path, parent: &Path, cancel: &CancellationToken) -> Result<Worktree> {
    super::create(project, parent, &Closed::default(), cancel).await
}

async fn finish(wt: &Worktree, cancel: &CancellationToken) -> Result<Patch> {
    super::finish(wt, &[], cancel).await
}

async fn remove(wt: &Worktree, cancel: &CancellationToken) -> Result<()> {
    super::remove(wt, &[], cancel).await
}

async fn check_apply(project: &Path, patch: &[u8], cancel: &CancellationToken) -> Result<()> {
    let top = find_project_root(project);
    super::check_apply(project, &top, patch, &Closed::default(), cancel).await
}

async fn apply(project: &Path, patch: &[u8], cancel: &CancellationToken) -> Result<()> {
    let top = find_project_root(project);
    super::apply(project, &top, patch, &Closed::default(), cancel).await
}

async fn remove_stale(
    project: &Path,
    parent: &Path,
    id: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    super::remove_stale(project, parent, id, &Closed::default(), cancel).await
}

fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(key);
        }
    }
    let out = cmd
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["--no-optional-locks", "-c", "core.hooksPath=/dev/null"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

pub(super) struct Repo {
    _home: TempDir,
    pub(super) root: PathBuf,
    parent: PathBuf,
    token: CancellationToken,
}

impl Repo {
    fn empty() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("проект git");
        let parent = home.path().join("копии git");
        for dir in [&root, &parent] {
            fs::create_dir(dir).unwrap();
        }
        Self {
            _home: home,
            root,
            parent,
            token: CancellationToken::new(),
        }
    }

    pub(super) fn new() -> Self {
        let repo = Self::empty();
        let r = &repo.root;
        git(r, &["init", "-q"]);
        for (key, value) in [
            ("user.name", "Tester"),
            ("user.email", "test@example.org"),
            ("core.autocrlf", "false"),
        ] {
            git(r, &["config", key, value]);
        }
        fs::create_dir(r.join("src dir")).unwrap();
        for (name, data) in [
            ("src dir/code", "initial\n"),
            ("other", "original\n"),
            ("old", "rename\n"),
            ("delete", "gone\n"),
            (".gitignore", "*.skip\n"),
            ("crlf", "one\r\ntwo\r\n"),
        ] {
            fs::write(r.join(name), data).unwrap();
        }
        git(r, &["add", "."]);
        git(r, &["commit", "-qm", "base"]);
        repo
    }

    async fn create(&self) -> Worktree {
        create(&self.root, &self.parent, &self.token).await.unwrap()
    }

    fn snapshot(&self) -> Snapshot {
        let r = &self.root;
        Snapshot {
            index: fs::read(r.join(".git/index")).unwrap(),
            head: git(r, &["rev-parse", "HEAD"]),
            refs: git(r, &["show-ref"]),
            stash: git(r, &["stash", "list"]),
            status: git(r, &["status", "--porcelain=v1", "-zuall"]),
            files: files(r),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    index: Vec<u8>,
    head: Vec<u8>,
    refs: Vec<u8>,
    stash: Vec<u8>,
    status: Vec<u8>,
    files: Vec<(PathBuf, Vec<u8>)>,
}

fn files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.ends_with(".git") {
            continue;
        }
        if path.is_dir() {
            entries.extend(files(&path));
        } else {
            entries.push((path.clone(), fs::read(path).unwrap()));
        }
    }
    entries.sort();
    entries
}

#[tokio::test]
async fn dirty_parent_and_subdirectory() {
    let repo = Repo::new();
    let r = &repo.root;
    let token = &repo.token;
    fs::write(r.join("other"), "in stash").unwrap();
    git(r, &["stash", "push", "-q"]);
    fs::write(r.join("other"), "staged").unwrap();
    fs::write(r.join("added"), "staged new").unwrap();
    git(r, &["add", "."]);
    fs::write(r.join("other"), "unstaged").unwrap();
    fs::write(r.join("src dir/code"), "user\n").unwrap();
    fs::write(r.join("не в git"), "local").unwrap();
    fs::write(r.join("ignore.skip"), "private").unwrap();
    let before = repo.snapshot();
    let wt = create(&r.join("src dir"), &repo.parent, token)
        .await
        .unwrap();
    assert_eq!(repo.snapshot(), before);
    assert_eq!(wt.untracked_count, 1);
    assert_eq!(wt.untracked_names, ["не в git"]);
    assert_eq!(wt.project(), wt.root().join("src dir"));
    assert_eq!(fs::read(wt.project().join("code")).unwrap(), b"user\n");
    assert_eq!(fs::read(wt.root().join("other")).unwrap(), b"unstaged");
    assert_eq!(fs::read(wt.root().join("added")).unwrap(), b"staged new");
    assert!(!wt.root().join("не в git").exists());
    assert!(!wt.root().join("ignore.skip").exists());
    assert!(finish(&wt, token).await.unwrap().bytes.is_empty());
    fs::write(wt.project().join("code"), "agent\n").unwrap();
    let patch = finish(&wt, token).await.unwrap();
    remove(&wt, token).await.unwrap();
    check_apply(&r.join("src dir"), &patch.bytes, token)
        .await
        .unwrap();
    assert_eq!(repo.snapshot(), before);
    apply(&r.join("src dir"), &patch.bytes, token)
        .await
        .unwrap();
    let mut expected = before;
    expected
        .files
        .iter_mut()
        .find(|(p, _)| p.ends_with("code"))
        .unwrap()
        .1 = b"agent\n".to_vec();
    assert_eq!(repo.snapshot(), expected);
}

#[tokio::test]
async fn clean_committed_and_uncommitted_patch_round_trips() {
    let repo = Repo::new();
    let r = &repo.root;
    let token = &repo.token;
    let hook = r.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho ran > hook-mark\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let before = repo.snapshot();
    let wt = repo.create().await;
    let w = wt.root();
    assert!(!w.join("hook-mark").exists());
    assert_eq!(git(w, &["rev-parse", "HEAD"]), before.head);
    assert_eq!(git(w, &["rev-parse", "--abbrev-ref", "HEAD"]), b"HEAD\n");
    fs::rename(w.join("old"), w.join("новое имя")).unwrap();
    fs::rename(w.join("delete"), w.join("delete.skip")).unwrap();
    git(w, &["add", "."]);
    git(w, &["commit", "-qm", "agent"]);
    fs::write(w.join("crlf"), "one\r\nthree\r\n").unwrap();
    fs::write(w.join("data.bin"), [0, 255, 23]).unwrap();
    fs::write(w.join("file.skip"), "ignore").unwrap();
    fs::write(w.join("new file"), "new\nfile\n").unwrap();
    let patch = finish(&wt, token).await.unwrap();
    assert_eq!(patch.files.len(), 6);
    let counts = |name: &str| {
        let f = patch.files.iter().find(|f| f.path == name).unwrap();
        (f.added, f.removed)
    };
    assert_eq!(counts("new file"), (Some(2), Some(0)));
    assert_eq!(counts("data.bin"), (None, None));
    assert_eq!(counts("crlf"), (Some(1), Some(1)));
    assert_eq!(counts("delete"), (Some(0), Some(1)));
    assert_eq!(counts("новое имя"), (Some(1), Some(0)));
    assert_eq!(counts("old"), (Some(0), Some(1)));
    assert_eq!(repo.snapshot(), before);
    check_apply(r, &patch.bytes, token).await.unwrap();
    assert_eq!(repo.snapshot(), before);
    apply(r, &patch.bytes, token).await.unwrap();
    let after = repo.snapshot();
    assert_eq!(after.index, before.index);
    assert_eq!(after.head, before.head);
    assert_eq!(after.refs, before.refs);
    assert_eq!(after.stash, before.stash);
    assert_ne!(after.status, before.status);
    assert_eq!(fs::read(r.join("crlf")).unwrap(), b"one\r\nthree\r\n");
    assert_eq!(fs::read(r.join("data.bin")).unwrap(), [0, 255, 23]);
    assert_eq!(fs::read(r.join("новое имя")).unwrap(), b"rename\n");
    assert_eq!(fs::read(r.join("new file")).unwrap(), b"new\nfile\n");
    for omitted in ["file.skip", "old", "delete"] {
        assert!(!r.join(omitted).exists());
    }
    remove(&wt, token).await.unwrap();
    assert_eq!(repo.snapshot(), after);
}

#[tokio::test]
async fn conflict_rechecks_entire_patch_before_writing() {
    let repo = Repo::new();
    let token = &repo.token;
    let before = repo.snapshot();
    let wt = repo.create().await;
    for name in ["other", "src dir/code"] {
        fs::write(wt.root().join(name), "agent\n").unwrap();
    }
    let patch = finish(&wt, token).await.unwrap();
    remove(&wt, token).await.unwrap();
    check_apply(&repo.root, &patch.bytes, token).await.unwrap();
    assert_eq!(repo.snapshot(), before);
    fs::write(repo.root.join("src dir/code"), "changed\n").unwrap();
    let dirty = repo.snapshot();
    for result in [
        check_apply(&repo.root, &patch.bytes, token).await,
        apply(&repo.root, &patch.bytes, token).await,
    ] {
        assert!(matches!(result,Err(Error::Conflict(ref msg)) if msg.contains("src dir/code")));
    }
    assert_eq!(repo.snapshot(), dirty);
}

#[tokio::test]
async fn crash_cleanup_is_scoped_to_one_locked_copy() {
    let repo = Repo::new();
    let r = &repo.root;
    let token = &repo.token;
    let foreign_id = "naparnik-0123456789abcdef";
    let foreign = repo.parent.join(foreign_id);
    git(
        r,
        &[
            "worktree",
            "add",
            "--detach",
            "--lock",
            "--reason",
            "someone else",
            foreign.to_str().unwrap(),
        ],
    );
    fs::write(foreign.join("mine"), "unrelated").unwrap();
    let before = repo.snapshot();
    let (first, second) = tokio::join!(repo.create(), repo.create());
    let id = first.id().to_owned();
    let file = first.root().join("other");
    let mut permissions = file.metadata().unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    drop(first);
    for wrong in ["..", foreign_id] {
        assert!(matches!(
            remove_stale(r, &repo.parent, wrong, token).await,
            Err(Error::Ownership)
        ));
    }
    remove_stale(r, &repo.parent, &id, token).await.unwrap();
    assert!(!repo.parent.join(&id).exists());
    assert!(second.root().join("other").exists());
    assert_eq!(fs::read(foreign.join("mine")).unwrap(), b"unrelated");
    assert_eq!(repo.snapshot(), before);
    remove(&second, token).await.unwrap();
    assert_eq!(repo.snapshot(), before);
    let list = git(r, &["worktree", "list", "--porcelain", "-z"]);
    assert_eq!(
        fields(&list)
            .filter(|f| f.starts_with(b"worktree "))
            .count(),
        2
    );
    assert!(foreign.join("mine").exists());
}

#[tokio::test]
async fn invalid_inputs_are_distinct_and_non_mutating() {
    let repo = Repo::empty();
    let r = &repo.root;
    let token = &repo.token;
    assert!(matches!(
        create(r, &repo.parent, token).await,
        Err(Error::NotRepository)
    ));
    assert!(matches!(
        check(r, &repo.parent).await,
        Err(Error::NotRepository)
    ));
    assert!(files(r).is_empty());
    git(r, &["init", "-q"]);
    let unborn = files(&r.join(".git"));
    assert!(matches!(
        create(r, &repo.parent, token).await,
        Err(Error::NoCommits)
    ));
    assert!(matches!(
        check(r, &repo.parent).await,
        Err(Error::NoCommits)
    ));
    assert_eq!(files(&r.join(".git")), unborn);
    assert!(files(r).is_empty());
    let bare = r.join("bare.git");
    git(r, &["init", "--bare", "-q", "bare.git"]);
    let empty = files(&bare);
    assert!(matches!(
        create(&bare, &repo.parent, token).await,
        Err(Error::Bare)
    ));
    assert_eq!(files(&bare), empty);
    assert!(files(&repo.parent).is_empty());
}

#[tokio::test]
async fn missing_git_and_cancellation_leave_no_copy() {
    let repo = Repo::new();
    let r = &repo.root;
    let before = repo.snapshot();
    let nowhere = git::program_on("", r, &Closed::default());
    assert!(matches!(
        nowhere,
        Err(Error::Program(ProgramError::Missing))
    ));
    assert!(matches!(
        create(r, r, &repo.token).await,
        Err(Error::Ownership)
    ));
    // Also for a directory that is not made yet, and without making it.
    let missing = Path::new("later/agents");
    assert!(matches!(
        check(r, &r.join(missing)).await,
        Err(Error::Ownership)
    ));
    check(r, &repo.parent.join(missing)).await.unwrap();
    assert!(!repo.parent.join("later").exists());
    assert_eq!(repo.snapshot(), before);
    let wt = repo.create().await;
    let stop = CancellationToken::new();
    stop.cancel();
    assert!(matches!(
        create(r, &repo.parent, &stop).await,
        Err(Error::Cancelled)
    ));
    assert!(matches!(finish(&wt, &stop).await, Err(Error::Cancelled)));
    assert!(matches!(apply(r, b"", &stop).await, Err(Error::Cancelled)));
    assert!(matches!(remove(&wt, &stop).await, Err(Error::Cancelled)));
    assert!(wt.root().is_dir());
    remove(&wt, &repo.token).await.unwrap();
    assert!(files(&repo.parent).is_empty());
    assert_eq!(repo.snapshot(), before);
}

#[tokio::test]
async fn auto_crlf_checkout_patch_keeps_line_endings() {
    let repo = Repo::new();
    let r = &repo.root;
    let token = &repo.token;
    git(r, &["config", "core.autocrlf", "true"]);
    fs::write(r.join("other"), b"original\r\n").unwrap();
    let before = repo.snapshot();
    let wt = repo.create().await;
    assert_eq!(fs::read(wt.root().join("other")).unwrap(), b"original\r\n");
    fs::write(wt.root().join("other"), b"updated\r\n").unwrap();
    let patch = finish(&wt, token).await.unwrap();
    remove(&wt, token).await.unwrap();
    assert_eq!(repo.snapshot(), before);
    apply(r, &patch.bytes, token).await.unwrap();
    assert_eq!(fs::read(r.join("other")).unwrap(), b"updated\r\n");
    let after = repo.snapshot();
    assert_eq!(after.index, before.index);
    assert_eq!(after.head, before.head);
    assert_eq!(after.refs, before.refs);
    assert_eq!(after.stash, before.stash);
    assert_eq!(after.status, b" M other\0");
}

#[tokio::test]
async fn missing_checkout_and_replaced_directory() {
    let repo = Repo::new();
    let before = repo.snapshot();
    let wt = repo.create().await;
    let moved = repo.parent.join("moved");
    fs::rename(wt.root(), &moved).unwrap();
    fs::create_dir(wt.root()).unwrap();
    let unrelated = wt.root().join("unrelated");
    fs::write(&unrelated, "keep").unwrap();
    assert!(remove(&wt, &repo.token).await.is_err());
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
    fs::rename(wt.root(), repo.parent.join("replacement")).unwrap();
    remove_stale(&repo.root, &repo.parent, wt.id(), &repo.token)
        .await
        .unwrap();
    assert!(moved.join("other").exists());
    let list = git(&repo.root, &["worktree", "list", "--porcelain", "-z"]);
    assert_eq!(
        fields(&list)
            .filter(|f| f.starts_with(b"worktree "))
            .count(),
        1
    );
    assert_eq!(repo.snapshot(), before);
}

#[tokio::test]
async fn dirty_users_untracked_file_is_a_conflict() {
    let repo = Repo::new();
    for i in 0..12 {
        fs::write(repo.root.join(format!("local {i:02}")), "mine").unwrap();
    }
    let before = repo.snapshot();
    let wt = repo.create().await;
    assert_eq!(wt.untracked_count, 12);
    assert_eq!(wt.untracked_names.len(), 10);
    fs::write(wt.root().join("local 02"), "agent").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    assert!(
        matches!(apply(&repo.root,&patch.bytes,&repo.token).await,Err(Error::Conflict(msg)) if msg.contains("local 02"))
    );
    assert_eq!(repo.snapshot(), before);
}

#[tokio::test]
async fn later_edit_in_same_file_survives_and_empty_project_exists() {
    let repo = Repo::new();
    let r = &repo.root;
    let token = &repo.token;
    let project = r.join("new folder");
    fs::create_dir(&project).unwrap();
    let middle = "1\n2\n3\n4\n5\n6\n7\n8\n";
    fs::write(r.join("other"), format!("start\n{middle}end\n")).unwrap();
    let before = repo.snapshot();
    let wt = create(&project, &repo.parent, token).await.unwrap();
    assert!(wt.project().is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            wt.root().metadata().unwrap().permissions().mode() & 0o077,
            0
        );
    }
    fs::write(wt.root().join("other"), format!("agent\n{middle}end\n")).unwrap();
    let patch = finish(&wt, token).await.unwrap();
    remove(&wt, token).await.unwrap();
    assert_eq!(repo.snapshot(), before);
    fs::write(r.join("other"), format!("start\n{middle}user\n")).unwrap();
    let mut expected = repo.snapshot();
    expected
        .files
        .iter_mut()
        .find(|(p, _)| p.ends_with("other"))
        .unwrap()
        .1 = format!("agent\n{middle}user\n").into_bytes();
    apply(r, &patch.bytes, token).await.unwrap();
    assert_eq!(repo.snapshot(), expected);
}

mod arrival;
mod litter;
mod named;
mod programs;
mod settings;
mod submodules;

#[tokio::test(start_paused = true)]
async fn removal_can_time_out_before_any_files_are_touched() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let _held = super::REGISTRATIONS.lock().await;
    let result = super::cleanup::without_git(
        dir.path(),
        dir.path(),
        "naparnik-0123456789abcdef",
        Error::Ownership,
        &cancel,
    )
    .await;
    assert!(matches!(result, Err(Error::RemovalTimeout(d)) if d.as_secs() == 10));
}

#[test]
fn only_a_failure_of_the_look_itself_is_inconclusive() {
    let io = std::io::Error::other("busy");
    for error in [
        Error::Timeout(super::CHECK_TIMEOUT),
        Error::CheckTimeout(super::CHECK_TIMEOUT),
        Error::IncludeTimeout(super::CHECK_TIMEOUT),
        Error::Cancelled,
        Error::Io(io),
    ] {
        assert!(error.is_inconclusive(), "{error}");
    }
    for error in [
        Error::Program(ProgramError::Missing),
        Error::NotRepository,
        Error::Bare,
        Error::NoCommits,
        Error::Ownership,
        Error::Git("unsupported".into()),
    ] {
        assert!(!error.is_inconclusive(), "{error}");
    }
}

/// `git worktree add` and `remove` read the files of all the registrations: one that another Git
/// is just writing makes them fail.
#[tokio::test]
async fn copies_are_made_and_removed_at_the_same_time() {
    let repo = Repo::new();
    for _ in 0..4 {
        let mut adding = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let (root, parent) = (repo.root.clone(), repo.parent.clone());
            let token = repo.token.clone();
            adding.spawn(async move { create(&root, &parent, &token).await.unwrap() });
        }
        let mut removing = tokio::task::JoinSet::new();
        for wt in adding.join_all().await {
            let token = repo.token.clone();
            removing.spawn(async move { remove(&wt, &token).await.unwrap() });
        }
        removing.join_all().await;
    }
}
