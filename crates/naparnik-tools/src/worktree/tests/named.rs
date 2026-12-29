#![cfg(test)]
//! The named copies of `--worktree`.
use std::future::pending;
use std::path::PathBuf;
use std::time::Duration;

use naparnik_testkit::link_dir;

use super::super::named::{Left, Named, is_name};
use super::{Closed, Error, Path, Repo, Result, fs, git};

const NOTHING: Left = Left {
    files: 0,
    commits: 0,
    hidden: 0,
    operation: false,
    submodules: false,
    ignored: Vec::new(),
    locked: None,
};

/// Without other directories that no Git is taken from.
pub(super) async fn find(
    start: &Path,
    original: &Path,
    parent: &Path,
    name: &str,
) -> Result<Named> {
    super::super::named::find(start, original, parent, name, &Closed::default()).await
}

impl Repo {
    async fn look(&self, project: &Path, name: &str) -> Result<Named> {
        find(project, &self.root, &self.parent, name).await
    }

    pub(in crate::worktree) async fn named(&self, project: &Path) -> Named {
        let copy = self.look(project, "fix").await.unwrap();
        copy.make(pending()).await.unwrap();
        copy
    }

    fn commit(&self, name: &str) -> String {
        let commit = git(&self.root, &["rev-parse", name]);
        String::from_utf8(commit).unwrap().trim().to_owned()
    }

    /// What a start leaves that was killed while it wrote the files: the mark, the branch and a
    /// part of the copy without an index.
    fn half_made(&self) -> (PathBuf, PathBuf) {
        let root = self.parent.join("fix");
        let mark = self.parent.join(".fix.making");
        fs::write(&mark, self.commit("HEAD")).unwrap();
        let path = root.to_str().unwrap();
        let args = ["worktree", "add", "-q", "--no-checkout", "-b"];
        let args: Vec<&str> = args.into_iter().chain(["naparnik/fix", path]).collect();
        git(&self.root, &args);
        fs::write(root.join("other"), "original\n").unwrap();
        (root, mark)
    }

    fn has_branch(&self) -> bool {
        !git(&self.root, &["branch", "--list", "naparnik/fix"]).is_empty()
    }
}

#[test]
fn directory_warnings_quote_ten_names_and_count_the_others() {
    use super::super::staging::unreadable;

    let warning = |name: &str| format!("warning: could not open directory '{name}/': denied\r\n");
    let mut text = String::from("warning: unrelated\n");
    text.push_str(&warning("one\"\ntwo"));
    text.push_str(&warning("lost?"));
    for i in 1..=11 {
        text.push_str(&warning(&format!("dir{i}")));
    }
    let dirs = unreadable(text.as_bytes());
    assert_eq!(dirs.shown.len(), 10);
    assert_eq!(dirs.more, 3);
    assert!(dirs.quoted().starts_with(r#""one\"\ntwo", "dir1""#));
    assert!(dirs.quoted().ends_with("\"dir9\""));
    assert!(unreadable(b"hint: could not open directory 'ok/': denied").is_empty());
}

#[test]
fn names() {
    for name in ["fix", "a.b-c_1", "_x", "20261223T101010Z-abcdef"] {
        assert!(is_name(name), "{name}");
    }
    let long = "x".repeat(65);
    for name in [
        "", ".", "..", "a/b", "a\\b", "-x", ".x", "x.", "a..b", "a b", "x.lock", "x.LOCK", "имя",
        "a:b", &long,
    ] {
        assert!(!is_name(name), "{name}");
    }
}

#[tokio::test]
async fn a_copy_without_work_goes_and_leaves_the_repository_as_it_was() {
    let repo = Repo::new();
    fs::write(repo.root.join("other"), "mine\n").unwrap();
    fs::write(repo.root.join("new"), "untracked\n").unwrap();
    let before = repo.snapshot();
    let copy = repo.named(&repo.root).await;
    assert!(!copy.exists());
    assert_eq!((copy.tracked, copy.uncommitted), (6, 2));
    assert_eq!(copy.branch(), "naparnik/fix");
    assert_eq!(copy.root(), repo.parent.join("fix"));
    let head = git(copy.root(), &["symbolic-ref", "HEAD"]);
    assert_eq!(head, b"refs/heads/naparnik/fix\n");
    // The last commit, not the working state.
    assert_eq!(fs::read(copy.root().join("other")).unwrap(), b"original\n");
    assert!(!copy.root().join("new").exists());
    assert_eq!(copy.left().await.unwrap(), NOTHING);
    assert!(copy.remove().await.unwrap());
    assert!(!copy.root().exists());
    assert_eq!(repo.snapshot(), before);
    let mut entries = fs::read_dir(&repo.parent).unwrap();
    assert_eq!(entries.next().unwrap().unwrap().file_name(), ".remove.lock");
    assert!(entries.next().is_none());
}

#[tokio::test]
async fn amending_the_original_does_not_strand_an_untouched_copy() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let start = repo.commit("HEAD");
    git(&repo.root, &["commit", "--amend", "-qm", "rewritten"]);
    assert_ne!(repo.commit("HEAD"), repo.commit(copy.branch()));
    assert_eq!(copy.left().await.unwrap(), NOTHING);
    assert!(!copy.remove().await.unwrap());
    assert!(!copy.root().exists());
    assert_eq!(repo.commit(copy.branch()), start);
}

#[tokio::test]
async fn a_restart_keeps_the_branch_when_only_the_original_log_remembers_its_base() {
    let repo = Repo::new();
    git(&repo.root, &["commit", "-qm", "keep", "--allow-empty"]);
    let start = repo.commit("HEAD");
    let (_, mark) = repo.half_made();
    git(&repo.root, &["reset", "--hard", "HEAD~1"]);
    let copy = repo.named(&repo.root).await;
    assert!(!mark.exists());
    assert_eq!(repo.commit(copy.branch()), start);
    assert_eq!(copy.left().await.unwrap().commits, 1);
}

#[tokio::test]
async fn a_logged_base_no_longer_on_the_branch_keeps_the_copy_and_its_log() {
    let repo = Repo::new();
    git(&repo.root, &["commit", "-qm", "keep", "--allow-empty"]);
    let copy = repo.named(&repo.root).await;
    for root in [copy.root(), repo.root.as_path()] {
        git(root, &["reset", "--hard", "HEAD~1"]);
    }
    assert_eq!(copy.left().await.unwrap().commits, 1);
    assert!(matches!(copy.remove().await, Err(Error::Changed)));
    assert!(copy.root().is_dir() && repo.has_branch());
}

#[tokio::test]
async fn restarting_unlocks_only_an_interrupted_git_initialization() {
    for reason in ["initializing", "mine"] {
        let repo = Repo::new();
        let (root, mark) = repo.half_made();
        let path = root.to_str().unwrap();
        git(&repo.root, &["worktree", "lock", "--reason", reason, path]);
        let copy = repo.look(&repo.root, "fix").await.unwrap();
        let result = copy.make(pending()).await;
        if reason == "initializing" {
            result.unwrap();
            assert!(!mark.exists() && root.join("src dir/code").is_file());
            assert_eq!(copy.left().await.unwrap(), NOTHING);
        } else {
            assert!(matches!(result, Err(Error::Unfinished(dir)) if dir == root));
            assert!(mark.is_file() && root.join("other").is_file());
            let list = git(&repo.root, &["worktree", "list", "--porcelain"]);
            assert!(String::from_utf8(list).unwrap().contains("locked mine"));
        }
    }
}

#[tokio::test]
async fn a_missing_half_made_directory_can_be_created_again() {
    let repo = Repo::new();
    let (root, mark) = repo.half_made();
    fs::rename(&root, repo.parent.join("away")).unwrap();
    let copy = repo.named(&repo.root).await;
    assert!(!mark.exists() && root.join("src dir/code").is_file());
    assert_eq!(copy.left().await.unwrap(), NOTHING);
}

#[tokio::test]
async fn restarting_a_half_made_copy_reuses_the_last_branch_with_its_base() {
    let repo = Repo::new();
    let a = repo.look(&repo.root, "a").await.unwrap();
    a.make(pending()).await.unwrap();
    git(a.root(), &["commit", "-qm", "own", "--allow-empty"]);
    let commit = repo.commit(a.branch());
    let b = repo.look(a.root(), "b").await.unwrap();
    b.make(pending()).await.unwrap();
    let mark = repo.parent.join(".b.making");
    fs::write(&mark, &commit).unwrap();
    assert!(a.remove().await.unwrap());
    let interrupted = repo.look(&repo.root, "b").await.unwrap();
    assert!(matches!(
        interrupted.make(std::future::ready(())).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(fs::read(&mark).unwrap(), b"");
    assert_eq!(repo.commit("naparnik/b"), commit);
    let b = repo.look(&repo.root, "b").await.unwrap();
    b.make(pending()).await.unwrap();
    assert!(!mark.exists());
    assert_eq!(repo.commit("naparnik/b"), commit);
    assert_eq!(b.left().await.unwrap().commits, 1);
    assert!(matches!(b.remove().await, Err(Error::Changed)));
}

#[tokio::test]
async fn an_edit_only_in_the_index_stops_recreation() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let mark = repo.parent.join(".fix.making");
    fs::write(&mark, repo.commit("HEAD")).unwrap();
    let file = copy.root().join("other");
    fs::write(&file, "staged\n").unwrap();
    git(copy.root(), &["add", "other"]);
    fs::write(&file, "original\n").unwrap();
    let result = repo.look(&repo.root, "fix").await;
    assert!(matches!(result, Err(Error::Unfinished(_))));
    assert_eq!(git(copy.root(), &["show", ":other"]), b"staged\n");
    assert!(mark.is_file());
}

#[tokio::test]
async fn a_restart_keeps_the_only_record_of_a_reset_commit() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let mark = repo.parent.join(".fix.making");
    fs::write(&mark, repo.commit("HEAD")).unwrap();
    let again = repo.look(&repo.root, "fix").await.unwrap();
    git(
        copy.root(),
        &["commit", "-qm", "only here", "--allow-empty"],
    );
    git(copy.root(), &["reset", "-q", "--hard", "HEAD~1"]);
    assert!(matches!(
        again.make(pending()).await,
        Err(Error::Unfinished(_))
    ));
    assert!(mark.is_file() && repo.has_branch());
    assert_eq!(copy.left().await.unwrap().commits, 1);
}

#[tokio::test]
async fn restart_waits_for_removal_before_rechecking_files() {
    use naparnik_core::session::SessionLock;

    let repo = Repo::new();
    let (root, mark) = repo.half_made();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    let held = SessionLock::acquire(&repo.parent.join(".remove")).unwrap();
    let mut making = std::pin::pin!(copy.make(pending()));
    assert!(
        tokio::time::timeout(Duration::from_millis(250), &mut making)
            .await
            .is_err()
    );
    fs::write(root.join("late.skip"), "mine").unwrap();
    drop(held);
    assert!(matches!(making.await, Err(Error::Unfinished(_))));
    assert!(mark.is_file() && repo.has_branch());
    assert_eq!(fs::read(root.join("late.skip")).unwrap(), b"mine");
}

#[tokio::test]
async fn the_last_branch_keeps_the_commit_inherited_from_another_copy() {
    let repo = Repo::new();
    let a = repo.look(&repo.root, "a").await.unwrap();
    a.make(pending()).await.unwrap();
    git(a.root(), &["commit", "-qm", "own", "--allow-empty"]);
    let commit = repo.commit(a.branch());
    let b = repo.look(a.root(), "b").await.unwrap();
    b.make(pending()).await.unwrap();
    assert!(a.remove().await.unwrap());
    assert_eq!(b.left().await.unwrap().commits, 1);
    assert!(matches!(b.remove().await, Err(Error::Changed)));
    assert!(b.root().is_dir());
    assert_eq!(repo.commit(b.branch()), commit);
}

#[tokio::test]
async fn a_new_copy_can_go_while_the_original_still_holds_its_detached_base() {
    let repo = Repo::new();
    git(&repo.root, &["checkout", "-q", "--detach"]);
    git(&repo.root, &["commit", "-qm", "base", "--allow-empty"]);
    let head = repo.commit("HEAD");
    let copy = repo.named(&repo.root).await;
    assert_eq!(copy.left().await.unwrap(), NOTHING);
    assert!(copy.remove().await.unwrap());
    assert_eq!(repo.commit("HEAD"), head);
}

/// The original stands on the very commit of the copy without a branch: it is no base then.
#[tokio::test]
async fn commits_of_an_older_copy_count_until_another_branch_has_them() {
    let repo = Repo::new();
    let first = repo.named(&repo.root).await;
    git(first.root(), &["commit", "-qm", "own", "--allow-empty"]);
    let own = Left {
        commits: 1,
        ..NOTHING
    };
    git(&repo.root, &["checkout", "-q", "--detach", "naparnik/fix"]);
    for start in [repo.root.as_path(), first.root()] {
        let again = repo.named(start).await;
        assert_eq!(again.left().await.unwrap(), own);
        assert!(matches!(again.remove().await, Err(Error::Changed)));
        assert!(repo.has_branch());
    }
    let commit = repo.commit("naparnik/fix");
    git(&repo.root, &["update-ref", "refs/remotes/o/x", &commit]);
    // Started inside, removed from the original.
    let again = repo.named(first.root()).await;
    assert_eq!(again.left().await.unwrap(), NOTHING);
    assert!(again.remove().await.unwrap());
    assert!(!again.root().exists() && !repo.has_branch());
}

/// An ignored file, a repository in an ignored directory and a link (on Windows a junction).
#[tokio::test]
async fn ignored_files_keep_the_copy_untouched() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let target = repo.root.parent().unwrap().join("target");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("keep"), "mine").unwrap();
    fs::write(copy.root().join("env.skip"), "mine").unwrap();
    let nested = copy.root().join("deps.skip");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    fs::write(nested.join("work"), "mine").unwrap();
    let link = copy.root().join("link.skip");
    link_dir(&target, &link).unwrap();
    let left = copy.left().await.unwrap();
    assert!(left.only_ignored(), "{left:?}");
    let names = left.ignored.iter().map(|name| name.trim_end_matches('/'));
    let names: Vec<&str> = names.collect();
    assert_eq!(names, ["deps.skip", "env.skip", "link.skip"]);
    assert!(matches!(copy.remove().await, Err(Error::Changed)));
    for file in [
        copy.root().join("env.skip"),
        nested.join("work"),
        link.join("keep"),
    ] {
        assert_eq!(fs::read(file).unwrap(), b"mine");
    }
    assert!(nested.join(".git").is_dir() && repo.has_branch());
}

#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_directory_stops_both_checks_before_removal() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    assert_eq!(copy.left().await.unwrap(), NOTHING);
    let dir = copy.root().join("new work");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("notes"), "mine").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::read_dir(&dir).is_err();
    let left = copy.left().await;
    let removal = copy.remove().await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    if denied {
        for error in [left.unwrap_err(), removal.unwrap_err()] {
            assert!(error.to_string().contains("\"new work\""), "{error}");
        }
    }
    assert!(repo.has_branch() && copy.root().join("other").is_file());
    assert_eq!(fs::read(dir.join("notes")).unwrap(), b"mine");
    assert_eq!(copy.left().await.unwrap().files, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_tracked_file_below_a_readable_directory_without_search_keeps_the_copy() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let dir = copy.root().join("src dir");
    let file = dir.join("code");
    fs::write(&file, "changed\n").unwrap();
    for skipped in [false, true] {
        if skipped {
            git(
                copy.root(),
                &["update-index", "--skip-worktree", "src dir/code"],
            );
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o600)).unwrap();
        let denied = file.symlink_metadata().is_err();
        let left = copy.left().await;
        let removal = copy.remove().await;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        if skipped {
            assert_eq!(left.unwrap().hidden, 1);
        } else if denied {
            assert!(matches!(left, Err(Error::Git(why)) if why.contains("src dir/code")));
        }
        assert!(removal.is_err());
        assert_eq!(fs::read(&file).unwrap(), b"changed\n");
        assert!(repo.has_branch() && copy.root().join("other").is_file());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_ignored_directory_is_listed_without_opening_it() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let dir = copy.root().join("cache.skip");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("entry"), "cached").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let left = copy.left().await;
    let removal = copy.remove().await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let left = left.unwrap();
    assert!(left.only_ignored(), "{left:?}");
    assert_eq!(left.ignored, ["cache.skip/"]);
    assert!(matches!(removal, Err(Error::Changed)));
    assert_eq!(fs::read(dir.join("entry")).unwrap(), b"cached");
}

#[tokio::test]
async fn a_locked_copy_stays() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let path = copy.root().to_str().unwrap();
    git(&repo.root, &["worktree", "lock", "--reason", "mine", path]);
    let left = copy.left().await.unwrap();
    assert_eq!(left.locked.as_deref(), Some("mine"));
    assert!(!left.is_nothing() && !left.only_ignored());
    assert!(matches!(copy.remove().await, Err(Error::Changed)));
    assert!(copy.root().is_dir() && repo.has_branch());
}

/// Commits that only a reflog of the copy still knows.
#[tokio::test]
async fn commits_left_behind_are_work() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let root = copy.root();
    git(root, &["commit", "-qm", "reset away", "--allow-empty"]);
    git(root, &["reset", "-q", "--hard", "HEAD~1"]);
    assert_eq!(copy.left().await.unwrap().commits, 1);
    git(root, &["checkout", "-q", "--detach"]);
    git(root, &["commit", "-qm", "loose", "--allow-empty"]);
    git(root, &["checkout", "-q", "naparnik/fix"]);
    assert_eq!(copy.left().await.unwrap().commits, 2);
    assert!(matches!(copy.remove().await, Err(Error::Changed)));
    assert!(root.is_dir() && repo.has_branch());
}

/// Without its reflog nobody can tell what was left behind.
#[tokio::test]
async fn a_copy_without_its_reflog_stays() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let log = git(copy.root(), &["rev-parse", "--git-path", "logs/HEAD"]);
    let log = copy.root().join(String::from_utf8(log).unwrap().trim());
    fs::rename(log, repo.parent.join("log")).unwrap();
    assert!(matches!(copy.left().await, Err(Error::NoReflog)));
    assert!(matches!(copy.remove().await, Err(Error::NoReflog)));
    assert!(copy.root().is_dir() && repo.has_branch());
}

/// Files, ignored ones too, and commits that appear between the look and the removal.
#[tokio::test]
async fn late_work_stops_the_removal() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    assert_eq!(copy.left().await.unwrap(), NOTHING);
    for name in ["late", "late.skip"] {
        let late = copy.root().join(name);
        fs::write(&late, "x").unwrap();
        assert!(matches!(copy.remove().await, Err(Error::Changed)));
        assert_eq!(fs::read(&late).unwrap(), b"x");
        fs::rename(&late, repo.parent.join(name)).unwrap();
    }
    git(copy.root(), &["commit", "-qm", "own", "--allow-empty"]);
    assert!(matches!(copy.remove().await, Err(Error::Changed)));
    assert!(copy.root().is_dir() && repo.has_branch());
}

#[tokio::test]
async fn a_branch_in_use_elsewhere_stays() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    git(copy.root(), &["checkout", "-q", "--detach"]);
    git(&repo.root, &["checkout", "-q", "naparnik/fix"]);
    assert!(!copy.remove().await.unwrap());
    assert!(!copy.root().exists() && repo.has_branch());
}

#[tokio::test]
async fn unfinished_operations_and_hidden_files_are_work() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    let root = copy.root();
    for (on, off) in [
        ("--assume-unchanged", "--no-assume-unchanged"),
        ("--skip-worktree", "--no-skip-worktree"),
    ] {
        git(root, &["update-index", on, "other"]);
        fs::write(root.join("other"), "hidden\n").unwrap();
        let left = copy.left().await.unwrap();
        assert_eq!((left.files, left.hidden), (0, 1), "{on}");
        git(root, &["update-index", off, "other"]);
        git(root, &["checkout", "--", "other"]);
    }
    assert_eq!(copy.left().await.unwrap(), NOTHING);
    git(root, &["bisect", "start"]);
    let left = copy.left().await.unwrap();
    assert!(left.operation && !left.is_nothing());
}

/// Ctrl+C in the middle: nothing stays, and the name can be used again.
#[tokio::test]
async fn an_interrupted_start_leaves_nothing() {
    let repo = Repo::new();
    let before = repo.snapshot();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    let mark = repo.parent.join(".fix.making");
    let stop = async {
        while !mark.exists() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    assert!(matches!(copy.make(stop).await, Err(Error::Cancelled)));
    assert!(!copy.root().exists() && !mark.exists());
    assert_eq!(repo.snapshot(), before);
    let copy = repo.named(&repo.root).await;
    assert_eq!(copy.left().await.unwrap(), NOTHING);
}

#[tokio::test]
async fn a_timed_out_check_after_interruption_keeps_the_copy_until_restart() {
    let repo = Repo::new();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    let file = copy.root().join("other");
    let mark = repo.parent.join(".fix.making");
    let stop = async {
        while !copy.root().join(".git").is_file() {
            tokio::task::yield_now().await;
        }
        // A prefix of the tracked file would pass the check and be removed.
        fs::write(&file, "orig").unwrap();
    };
    let made = copy.make_with_limit(stop, Duration::ZERO).await;
    assert!(matches!(made, Err(Error::Cancelled)));
    assert!(mark.is_file() && repo.has_branch());
    assert_eq!(fs::read(&file).unwrap(), b"orig");
    let again = repo.named(&repo.root).await;
    assert!(!again.exists() && !mark.exists());
    assert_eq!(fs::read(file).unwrap(), b"original\n");
}

#[tokio::test]
async fn an_interruption_keeps_an_edit_to_a_tracked_file() {
    let repo = Repo::new();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    let file = copy.root().join("other");
    let stop = async {
        while !copy.root().join(".git").is_file() {
            tokio::task::yield_now().await;
        }
        fs::write(&file, "mine").unwrap();
    };
    assert!(matches!(copy.make(stop).await, Err(Error::Cancelled)));
    assert_eq!(fs::read(file).unwrap(), b"mine");
    assert!(repo.parent.join(".fix.making").is_file());
}

#[tokio::test]
async fn an_interrupted_checkout_keeps_files_added_during_startup() {
    let repo = Repo::new();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    let notes = copy.root().join("notes.skip");
    let stop = async {
        while !copy.root().join(".git").is_file() {
            tokio::task::yield_now().await;
        }
        fs::write(&notes, "mine").unwrap();
    };
    assert!(matches!(copy.make(stop).await, Err(Error::Cancelled)));
    assert_eq!(fs::read(notes).unwrap(), b"mine");
    assert!(repo.parent.join(".fix.making").is_file() && repo.has_branch());
}

#[tokio::test]
async fn a_checkout_interrupted_mid_file_frees_the_name() {
    for written in ["", "orig"] {
        let repo = Repo::new();
        let (root, mark) = repo.half_made();
        fs::write(root.join("other"), written).unwrap();
        let copy = repo.named(&repo.root).await;
        assert!(!copy.exists() && !mark.exists());
        assert_eq!(fs::read(root.join("other")).unwrap(), b"original\n");
        assert!(root.join("src dir/code").is_file());
    }
}

#[tokio::test]
async fn a_checkout_can_restart_with_stash_counts_enabled() {
    let repo = Repo::new();
    git(&repo.root, &["config", "status.showStash", "true"]);
    fs::write(repo.root.join("other"), "saved\n").unwrap();
    git(&repo.root, &["stash", "push", "-q"]);
    let stash = repo.commit("refs/stash");
    let (root, mark) = repo.half_made();
    let copy = repo.named(&repo.root).await;
    assert!(!copy.exists() && !mark.exists());
    assert!(root.join("src dir/code").is_file());
    assert_eq!(repo.commit("refs/stash"), stash);
}

#[cfg(unix)]
#[tokio::test]
async fn a_checkout_can_restart_with_uniform_file_modes() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    git(&repo.root, &["config", "core.filemode", "true"]);
    let (root, mark) = repo.half_made();
    fs::set_permissions(&mark, fs::Permissions::from_mode(0o755)).unwrap();
    for name in [".git", "other"] {
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let copy = repo.named(&repo.root).await;
    assert!(!copy.exists() && !mark.exists());
    assert_eq!(fs::read(root.join("other")).unwrap(), b"original\n");
    assert!(root.join("src dir/code").is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn changing_the_mode_of_the_whole_copy_keeps_it() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    let (root, mark) = repo.half_made();
    for name in [".git", "other"] {
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let found = repo.look(&repo.root, "fix").await;
    assert!(matches!(found, Err(Error::Unfinished(_))));
    assert!(mark.exists() && root.join("other").is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn changing_only_the_execute_bit_keeps_the_unfinished_copy() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    let (root, mark) = repo.half_made();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    let file = root.join("other");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o744)).unwrap();
    assert!(matches!(
        copy.make(pending()).await,
        Err(Error::Unfinished(_))
    ));
    git(&root, &["config", "core.filemode", "false"]);
    let found = repo.look(&repo.root, "fix").await;
    assert!(matches!(found, Err(Error::Unfinished(_))));
    assert!(mark.is_file());
    assert_eq!(fs::read(&file).unwrap(), b"original\n");
    assert_ne!(file.metadata().unwrap().permissions().mode() & 0o100, 0);
}

#[tokio::test]
async fn a_complete_crlf_file_reported_as_modified_frees_the_name() {
    let repo = Repo::new();
    // The blob already has CRLF before the project asks Git to convert it.
    let attributes = "crlf text eol=crlf\n";
    fs::write(repo.root.join(".gitattributes"), attributes).unwrap();
    git(&repo.root, &["add", ".gitattributes"]);
    git(&repo.root, &["commit", "-qm", "convert line endings"]);
    let (root, mark) = repo.half_made();
    fs::write(root.join(".gitattributes"), attributes).unwrap();
    fs::write(root.join("crlf"), b"one\r\ntwo\r\n").unwrap();
    git(&root, &["read-tree", "HEAD"]);
    let status = git(&root, &["status", "--porcelain", "-z", "--", "crlf"]);
    assert_eq!(status, b" M crlf\0");

    let copy = repo.named(&repo.root).await;
    assert!(!copy.exists() && !mark.exists());
    assert_eq!(fs::read(root.join("crlf")).unwrap(), b"one\r\ntwo\r\n");
    assert!(root.join("src dir/code").is_file());
}

#[tokio::test]
async fn checking_an_interrupted_checkout_has_the_full_checkout_timeout() {
    let repo = Repo::new();
    let (root, _) = repo.half_made();
    let program = super::super::git::program(&repo.root, &Closed::default()).unwrap();
    let git = super::super::named::open_unfinished(&program, &root, &repo.token)
        .await
        .unwrap();
    assert_eq!(git.timeout, Duration::from_secs(30 * 60));
}

#[tokio::test]
async fn a_partial_checkout_uses_the_bytes_git_writes_and_rechecks_before_removal() {
    let repo = Repo::new();
    fs::write(repo.root.join(".gitattributes"), "other text eol=crlf\n").unwrap();
    git(&repo.root, &["add", ".gitattributes"]);
    git(&repo.root, &["commit", "-qm", "checkout with CRLF"]);
    let (root, mark) = repo.half_made();
    fs::copy(
        repo.root.join(".gitattributes"),
        root.join(".gitattributes"),
    )
    .unwrap();
    let path = root.join("other");
    fs::write(&path, "original\r").unwrap();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    fs::write(&path, "origX").unwrap();
    assert!(matches!(
        copy.make(pending()).await,
        Err(Error::Unfinished(_))
    ));
    assert_eq!(fs::read(path).unwrap(), b"origX");
    assert!(mark.exists());
}

#[tokio::test]
async fn an_interrupted_checkout_without_a_head_log_frees_the_name() {
    let repo = Repo::new();
    let (root, mark) = repo.half_made();
    let log = git(&root, &["rev-parse", "--git-path", "logs/HEAD"]);
    let log = root.join(String::from_utf8(log).unwrap().trim());
    if log.exists() {
        fs::rename(log, repo.parent.join("log")).unwrap();
    }
    let copy = repo.named(&repo.root).await;
    assert!(!copy.exists() && !mark.exists());
    assert!(root.join("src dir/code").is_file());
}

#[tokio::test]
async fn a_partial_checkout_can_restart_with_reflogs_disabled() {
    let repo = Repo::new();
    git(&repo.root, &["config", "core.logAllRefUpdates", "false"]);
    let (root, mark) = repo.half_made();
    fs::write(root.join("other"), "ori").unwrap();
    git(&repo.root, &["commit", "-qm", "newer", "--allow-empty"]);
    let copy = repo.named(&repo.root).await;
    assert!(!mark.exists());
    assert_eq!(repo.commit(copy.branch()), repo.commit("HEAD"));
    assert_eq!(fs::read(root.join("other")).unwrap(), b"original\n");
    assert!(matches!(copy.remove().await, Err(Error::NoReflog)));
    assert!(root.is_dir() && repo.has_branch());
}

#[tokio::test]
async fn a_branch_without_a_log_still_protects_its_only_commit() {
    let repo = Repo::new();
    git(&repo.root, &["config", "core.logAllRefUpdates", "false"]);
    git(&repo.root, &["commit", "-qm", "keep", "--allow-empty"]);
    let start = repo.commit("HEAD");
    let (_, mark) = repo.half_made();
    git(&repo.root, &["reset", "--hard", "HEAD~1"]);
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    let kept = copy.make_with_report(pending()).await.unwrap();
    assert_eq!(kept.as_ref(), Some(&start));
    assert_eq!(repo.commit(copy.branch()), start);
    assert!(!mark.exists());
}

#[tokio::test]
async fn a_file_added_after_the_first_look_keeps_the_half_made_copy() {
    let repo = Repo::new();
    let (root, mark) = repo.half_made();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    fs::write(root.join("notes.skip"), "mine").unwrap();
    let made = copy.make(pending()).await;
    assert!(matches!(made, Err(Error::Unfinished(dir)) if dir == root));
    assert_eq!(fs::read(root.join("notes.skip")).unwrap(), b"mine");
    assert!(mark.is_file() && repo.has_branch());
}

#[tokio::test]
async fn a_half_made_copy_is_made_anew_unless_it_holds_other_files() {
    let repo = Repo::new();
    let (root, mark) = repo.half_made();
    fs::write(root.join("notes.skip"), "mine").unwrap();
    let refused = repo.look(&repo.root, "fix").await;
    assert!(matches!(refused, Err(Error::Unfinished(dir)) if dir == root));
    assert_eq!(fs::read(root.join("notes.skip")).unwrap(), b"mine");
    fs::rename(root.join("notes.skip"), repo.parent.join("notes")).unwrap();

    git(&repo.root, &["commit", "-qm", "newer", "--allow-empty"]);
    let copy = repo.named(&repo.root).await;
    assert!(!copy.exists() && !mark.exists());
    assert_eq!(repo.commit("naparnik/fix"), repo.commit("HEAD"));
    assert!(root.join("src dir/code").is_file());
    assert_eq!(copy.left().await.unwrap(), NOTHING);
}

#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_directory_stops_recreation_of_a_half_made_copy() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    let (root, mark) = repo.half_made();
    let dir = root.join("new work");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("notes"), "mine").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let refused = repo.look(&repo.root, "fix").await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(refused, Err(Error::Unfinished(path)) if path == root));
    assert!(mark.is_file() && repo.has_branch());
    assert_eq!(fs::read(dir.join("notes")).unwrap(), b"mine");
}

/// It is made between the look and the start, at the same commit.
#[tokio::test]
async fn a_branch_of_somebody_else_survives_a_failed_start() {
    let repo = Repo::new();
    let copy = repo.look(&repo.root, "fix").await.unwrap();
    git(&repo.root, &["branch", "naparnik/fix"]);
    assert!(matches!(copy.make(pending()).await, Err(Error::Git(_))));
    assert!(repo.has_branch() && !copy.root().exists());
    let refused = repo.look(&repo.root, "fix").await;
    assert!(matches!(refused, Err(Error::Branch(_))));
}

/// A clone of `repo` with its commits and directories, but not the contents of its files.
pub(super) fn partial_clone(repo: &Repo) -> PathBuf {
    let clone = repo.root.parent().unwrap().join("clone");
    let mut args = vec!["clone", "-q", "--no-checkout", "--no-local"];
    // Not in the settings of the repository: on macOS git does not find them there when the path has
    // Russian letters, and the clone gets every object.
    args.extend(["-u", "git -c uploadpack.allowFilter=true upload-pack"]);
    args.extend(["--filter=blob:none", ".", clone.to_str().unwrap()]);
    git(&repo.root, &args);
    let missing = ["rev-list", "--objects", "--all", "--missing=print"];
    assert!(git(&clone, &missing).contains(&b'?'));
    clone
}

/// The files of a partial clone are not fetched, though the remote is there.
#[tokio::test]
async fn missing_objects_are_an_error_and_are_not_fetched() {
    let repo = Repo::new();
    let clone = partial_clone(&repo);
    let url = repo.root.to_str().unwrap();
    git(&clone, &["remote", "set-url", "origin", url]);
    let copy = find(&clone, &clone, &repo.parent, "fix").await.unwrap();
    let made = copy.make(pending()).await;
    assert!(matches!(made, Err(Error::MissingObjects)), "{made:?}");
    assert!(!copy.root().exists());
    assert!(git(&clone, &["branch", "--list", "naparnik/*"]).is_empty());
}

#[tokio::test]
async fn a_second_start_goes_on_in_the_same_copy() {
    let repo = Repo::new();
    let first = repo.named(&repo.root).await;
    fs::write(first.root().join("other"), "changed\n").unwrap();
    fs::write(first.root().join("untracked"), "x").unwrap();
    let again = repo.named(&repo.root).await;
    assert!(again.exists());
    assert_eq!(again.root(), first.root());
    let files = |files| Left { files, ..NOTHING };
    assert_eq!(again.left().await.unwrap(), files(2));
    git(again.root(), &["checkout", "--", "other"]);
    assert_eq!(again.left().await.unwrap(), files(1));
    // An own commit stays the copy's own until another branch has it.
    git(again.root(), &["add", "."]);
    git(again.root(), &["commit", "-qm", "own"]);
    let commit = Left {
        commits: 1,
        ..NOTHING
    };
    assert_eq!(again.left().await.unwrap(), commit);
    git(&repo.root, &["merge", "-q", "naparnik/fix"]);
    assert_eq!(again.left().await.unwrap(), NOTHING);
    // Also a commit without any branch.
    git(again.root(), &["checkout", "-q", "--detach"]);
    git(again.root(), &["commit", "-qm", "loose", "--allow-empty"]);
    assert_eq!(again.left().await.unwrap(), commit);
}

#[tokio::test]
async fn a_foreign_branch_or_directory_is_left_alone() {
    let repo = Repo::new();
    let r = &repo.root;
    git(r, &["branch", "naparnik/fix"]);
    let before = repo.snapshot();
    let refused = repo.look(r, "fix").await;
    assert!(matches!(refused, Err(Error::Branch(name)) if name == "naparnik/fix"));
    let foreign = repo.parent.join("own");
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join("file"), "keep").unwrap();
    let refused = repo.look(r, "own").await;
    assert!(matches!(refused, Err(Error::Taken(dir)) if dir == foreign));
    // The copy of another repository.
    let other = Repo::new();
    git(
        &other.root,
        &[
            "worktree",
            "add",
            "-q",
            repo.parent.join("else").to_str().unwrap(),
        ],
    );
    let refused = repo.look(r, "else").await;
    assert!(matches!(refused, Err(Error::Taken(_))));
    assert_eq!(fs::read(foreign.join("file")).unwrap(), b"keep");
    assert_eq!(repo.snapshot(), before);
}

/// The user deleted the directory by hand: the commits of its branch come back with the name.
#[tokio::test]
async fn a_deleted_directory_is_made_again_on_its_branch() {
    let repo = Repo::new();
    let copy = repo.named(&repo.root).await;
    git(copy.root(), &["commit", "-qm", "own", "--allow-empty"]);
    fs::rename(copy.root(), repo.parent.join("away")).unwrap();
    let again = repo.named(&repo.root).await;
    assert!(again.root().join("other").exists());
    assert_eq!(again.left().await.unwrap().commits, 1);
}

#[tokio::test]
async fn a_subdirectory_is_the_same_one_in_the_copy() {
    let repo = Repo::new();
    let local = repo.root.join("local/only");
    fs::create_dir_all(&local).unwrap();
    let copy = repo.named(&local).await;
    assert_eq!(copy.project(), copy.root().join("local").join("only"));
    assert!(copy.project().is_dir());
    let again = repo.named(&repo.root.join("src dir")).await;
    assert!(again.project().join("code").is_file());
    assert_eq!(again.left().await.unwrap(), NOTHING);
}

#[tokio::test]
async fn hooks_do_not_run_and_a_failed_start_leaves_nothing() {
    let repo = Repo::new();
    let r = &repo.root;
    let hook = r.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\ntouch ran\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let copy = repo.named(r).await;
    assert_eq!(copy.left().await.unwrap(), NOTHING);
    assert!(copy.remove().await.unwrap());
    assert!(!repo.has_branch());
    // The place is taken between the look and the start.
    let late = repo.look(r, "fix").await.unwrap();
    fs::create_dir(repo.parent.join("fix")).unwrap();
    fs::write(repo.parent.join("fix/file"), "keep").unwrap();
    assert!(late.make(pending()).await.is_err());
    assert!(!repo.has_branch());
    assert_eq!(fs::read(repo.parent.join("fix/file")).unwrap(), b"keep");
}

#[tokio::test]
async fn without_a_repository_or_a_commit_there_is_no_copy() {
    let repo = Repo::empty();
    let look = || repo.look(&repo.root, "fix");
    assert!(matches!(look().await, Err(Error::NotRepository)));
    git(&repo.root, &["init", "-q"]);
    assert!(matches!(look().await, Err(Error::NoCommits)));
    git(&repo.root, &["init", "-q", "--bare", "bare"]);
    let bare = repo.look(&repo.root.join("bare"), "fix").await;
    assert!(matches!(bare, Err(Error::Bare)));
}
