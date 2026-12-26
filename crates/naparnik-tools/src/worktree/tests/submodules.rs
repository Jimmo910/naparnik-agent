#![cfg(test)]
//! A change of a submodule is left out of the patch and named; everything else arrives.
use super::{Error, Path, PathBuf, Repo, Worktree, apply, finish, fs, git, remove};
use crate::worktree::staging::refusal;

const LIST: &str = ".gitmodules";

/// A repository with two commits of the file `f`; the first and the second of them.
fn library(at: &Path) -> [String; 2] {
    fs::create_dir(at).unwrap();
    git(at, &["init", "-q"]);
    for (key, value) in [
        ("user.name", "Tester"),
        ("user.email", "test@example.org"),
        ("core.autocrlf", "false"),
    ] {
        git(at, &["config", key, value]);
    }
    ["first\n", "second\n"].map(|data| {
        fs::write(at.join("f"), data).unwrap();
        git(at, &["add", "."]);
        git(at, &["commit", "-qm", "data"]);
        commit_of(at)
    })
}

fn commit_of(repository: &Path) -> String {
    let head = git(repository, &["rev-parse", "HEAD"]);
    String::from_utf8(head).unwrap().trim_end().to_owned()
}

/// Checks out `commit` of `library` in the directory `at`, missing or empty.
fn checkout(library: &Path, at: &Path, commit: &str) {
    let (from, to) = (library.to_str().unwrap(), at.to_str().unwrap());
    let parent = at.parent().unwrap();
    git(
        parent,
        &["clone", "-q", "-c", "core.autocrlf=false", from, to],
    );
    git(at, &["checkout", "-q", "--detach", commit]);
}

fn entry(path: &str) -> String {
    format!("[submodule \"{path}\"]\n\tpath = {path}\n\turl = ../library\n")
}

/// A project whose submodule `sub dir` is at the first commit of the library.
struct Project {
    repo: Repo,
    library: PathBuf,
    commits: [String; 2],
}

impl Project {
    fn new() -> Self {
        let repo = Repo::new();
        let library = repo.parent.parent().unwrap().join("library");
        let commits = self::library(&library);
        let root = &repo.root;
        checkout(&library, &root.join("sub dir"), &commits[0]);
        fs::write(root.join(LIST), entry("sub dir")).unwrap();
        git(root, &["add", LIST, "sub dir"]);
        git(root, &["commit", "-qm", "submodule"]);
        Self {
            repo,
            library,
            commits,
        }
    }

    /// Checks out the submodule in a copy, where its directory is empty.
    fn fill(&self, wt: &Worktree, commit: usize) -> PathBuf {
        let at = wt.root().join("sub dir");
        checkout(&self.library, &at, &self.commits[commit]);
        at
    }

    /// Moves the work in the copy, with an edit of an ordinary file, into the project: the edit
    /// arrives, `named` are left out, and nothing else changes.
    async fn only_the_file_arrives(&self, wt: &Worktree, named: &[&str]) {
        let (root, token) = (&self.repo.root, &self.repo.token);
        fs::write(wt.root().join("other"), "agent\n").unwrap();
        let mut expected = self.repo.snapshot();
        let patch = finish(wt, token).await.unwrap();
        remove(wt, token).await.unwrap();
        assert_eq!(patch.submodules, named);
        let files: Vec<&str> = patch.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(files, ["other"]);
        apply(root, &patch.bytes, token).await.unwrap();
        let other = expected.files.iter_mut();
        let mut other = other.filter(|(path, _)| path.ends_with("other"));
        other.next().unwrap().1 = b"agent\n".to_vec();
        expected.status = b" M other\0".to_vec();
        assert_eq!(self.repo.snapshot(), expected);
        assert_eq!(commit_of(&root.join("sub dir")), self.commits[0]);
    }
}

#[tokio::test]
async fn a_submodule_initialized_after_the_first_look_keeps_the_unfinished_copy() {
    use super::named::find;
    use std::future::pending;

    let project = Project::new();
    let repo = &project.repo;
    let look = || find(&repo.root, &repo.root, &repo.parent, "fix");
    let copy = look().await.unwrap();
    copy.make(pending()).await.unwrap();
    let root = copy.root();
    let mark = repo.parent.join(".fix.making");
    fs::write(&mark, commit_of(root)).unwrap();
    let again = look().await.unwrap();

    let url = project.library.to_str().unwrap();
    git(root, &["config", "submodule.sub dir.url", url]);
    git(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
        ],
    );
    let dir = root.join("sub dir");
    fs::write(dir.join("f"), "edited").unwrap();
    fs::write(dir.join("notes"), "new").unwrap();
    assert!(matches!(
        again.make(pending()).await,
        Err(Error::Unfinished(path)) if path == root
    ));
    assert!(matches!(look().await, Err(Error::Unfinished(path)) if path == root));
    assert_eq!(fs::read(dir.join("f")).unwrap(), b"edited");
    assert_eq!(fs::read(dir.join("notes")).unwrap(), b"new");
    assert!(mark.is_file());
}

#[tokio::test]
async fn another_commit_of_a_submodule_is_named() {
    let project = Project::new();
    for committed in [false, true] {
        let wt = project.repo.create().await;
        project.fill(&wt, 1);
        if committed {
            git(wt.root(), &["commit", "-qam", "agent"]);
        }
        project.only_the_file_arrives(&wt, &["sub dir"]).await;
        git(&project.repo.root, &["checkout", "-q", "other"]);
    }
}

/// Git takes a `.git` with a `HEAD` alone, or a new repository, for a nested one and finds no commit
/// there. The directory is named and the work stays; without that `.git` there is a patch.
#[tokio::test]
async fn a_nested_repository_without_a_commit_is_named() {
    let repo = Repo::new();
    for is_whole in [false, true] {
        let wt = repo.create().await;
        let dir = wt.root().join("новый dir").join("inner");
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join("work"), "agent\n").unwrap();
        if is_whole {
            git(&dir, &["init", "-q"]);
        } else {
            fs::write(dir.join(".git/HEAD"), "ref: refs/heads/none\n").unwrap();
        }
        let refused = finish(&wt, &repo.token).await.map(|_| ());
        let is_named = matches!(
            &refused,
            Err(Error::Staging(it)) if it.nested.shown == ["новый dir/inner"] && it.nested.more == 0
        );
        assert!(is_named, "{refused:?}");
        assert_eq!(fs::read(dir.join("work")).unwrap(), b"agent\n");

        let aside = repo.parent.join(format!("moved-{is_whole}"));
        fs::rename(dir.join(".git"), aside).unwrap();
        let patch = finish(&wt, &repo.token).await.unwrap();
        assert_eq!(patch.files[0].path, "новый dir/inner/work");
        remove(&wt, &repo.token).await.unwrap();
    }
}

/// All of them are in one refusal, so that they can be dealt with at once. Of many, the first are
/// named and the others counted.
#[tokio::test]
async fn all_nested_repositories_without_a_commit_are_named_at_once() {
    let repo = Repo::new();
    for count in [2_usize, 10, 12] {
        let wt = repo.create().await;
        let names: Vec<String> = (0..count).map(|it| format!("новый {it:02}")).collect();
        for name in &names {
            let dir = wt.root().join(name);
            fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q"]);
            fs::write(dir.join("work"), "agent\n").unwrap();
        }
        let error = finish(&wt, &repo.token).await.map(|_| ()).unwrap_err();
        let Error::Staging(problem) = &error else {
            panic!("{error:?}");
        };
        let nested = &problem.nested;
        let shown = count.min(10);
        assert_eq!(nested.shown, names[..shown]);
        assert_eq!(nested.more, count - shown);
        // The text for the model has them too.
        let said = error.to_string();
        let quoted = format!("\"{}\"", names[..shown].join("\", \""));
        assert!(said.contains(&quoted), "{said}");
        assert_eq!(said.contains("and 2 more"), count == 12, "{said}");
        remove(&wt, &repo.token).await.unwrap();
    }
}

/// Git has a line or two for each file that it cannot add. Of many, the first are kept with the
/// causes ahead, and the others counted.
#[test]
fn a_long_error_of_git_add_is_cut_short() {
    let said = |lines: &[String]| match refusal(&lines.join("\n"), Some(b"")) {
        Error::Git(message) => message,
        other => panic!("{other:?}"),
    };
    let warnings = (0..3).map(|it| format!("warning: {it}"));
    let errors = (0..12).map(|it| format!("error: {it}"));
    let lines: Vec<String> = warnings.chain(errors).collect();
    let first_errors = lines[3..13].join("\n");
    assert_eq!(said(&lines), format!("{first_errors}\n... more lines: 5"));
    // A short one stays as it is.
    assert_eq!(said(&lines[..10]), lines[..10].join("\n"));
}

#[test]
fn only_errors_accompany_directory_names() {
    let other = |text: &str| {
        let Error::Staging(details) = refusal(text, Some(b"inner/\0")) else {
            panic!("expected a staging error");
        };
        assert_eq!(details.nested.shown, ["inner"]);
        details.other
    };
    let mut text = "warning: in the working copy of 'work', LF will be replaced by CRLF \
                    the next time Git touches it\n"
        .repeat(12);
    text.push_str("error: 'inner/' does not have a commit checked out\n");
    text.push_str("hint: Use git submodule add\n");
    assert!(other(&text).is_empty());
    let error = "error: open(\"work\"): Permission denied";
    text.push_str(error);
    assert_eq!(other(&text), error);
    text.push_str(&"\nfatal: cannot index file".repeat(10));
    assert!(other(&text).ends_with("\n... more lines: 1"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_directory_git_cannot_read_keeps_the_work_in_the_copy() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new();
    let wt = repo.create().await;
    let dir = wt.root().join("new work");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("one"), "agent\n").unwrap();
    let allow = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o100);
    let denied = fs::read_dir(&dir).is_err();
    let result = finish(&wt, &repo.token).await.map(|_| ());
    allow(0o700);
    if denied {
        let error = result.unwrap_err();
        assert!(error.to_string().contains("\"new work\""), "{error}");
    }
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(patch.files[0].path, "new work/one");
    remove(&wt, &repo.token).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_directory_with_an_inaccessible_tracked_file_is_named() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    let wt = repo.create().await;
    let dir = wt.root().join("src dir");
    fs::write(dir.join("code"), "agent\n").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::read_dir(&dir).is_err();
    let result = finish(&wt, &repo.token).await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    if denied {
        assert!(matches!(result, Err(Error::Staging(it)) if it.unreadable.shown == ["src dir"]));
    }
    assert_eq!(fs::read(dir.join("code")).unwrap(), b"agent\n");
    remove(&wt, &repo.token).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn an_ignored_unreadable_directory_does_not_block_the_patch() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new();
    let wt = repo.create().await;
    // The project's .gitignore contains *.skip.
    let cache = wt.root().join("cache.skip");
    fs::create_dir(&cache).unwrap();
    fs::write(cache.join("entry"), "cached\n").unwrap();
    fs::write(wt.root().join("work"), "agent\n").unwrap();
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o000)).unwrap();
    let result = finish(&wt, &repo.token).await;
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o700)).unwrap();
    let patch = result.unwrap();
    assert_eq!(patch.files.len(), 1);
    assert_eq!(patch.files[0].path, "work");
    remove(&wt, &repo.token).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn names_come_from_git_even_when_the_diagnostic_loses_characters() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let names = ["a, b", "line\nbreak", "odd\x01name", "quote\"here"];
    for name in names {
        let dir = wt.root().join(name);
        fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q"]);
    }
    let error = finish(&wt, &repo.token).await.map(|_| ()).unwrap_err();
    let Error::Staging(problem) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(problem.nested.shown, names);
    for name in names {
        assert!(error.to_string().contains(&format!("{name:?}")), "{error}");
    }
    remove(&wt, &repo.token).await.unwrap();
}

#[test]
fn other_errors_survive_even_after_many_nested_repositories() {
    let mut errors = String::new();
    let mut paths = String::new();
    for i in 0..12 {
        errors.push_str(&format!(
            "error: 'dir{i}/' does not have a commit checked out\n"
        ));
        paths.push_str(&format!("dir{i}/\0"));
    }
    errors.push_str("error: open(\"work\"): Permission denied\nfatal: cannot index work\n");
    let error = refusal(&errors, Some(paths.as_bytes()));
    let message = error.to_string();
    for part in [
        "\"dir0\"",
        "and 2 more",
        "Permission denied",
        "cannot index work",
    ] {
        assert!(message.contains(part), "{message}");
    }
    assert!(!message.contains("dir11"), "{message}");
}

#[test]
fn a_line_in_a_name_cannot_add_another_repository_to_the_report() {
    let path = "first\nerror: 'other/' does not have a commit checked out\nlast";
    let message = format!("error: '{path}/' does not have a commit checked out\n");
    let paths = format!("{path}/\0");
    let Error::Staging(details) = refusal(&message, Some(paths.as_bytes())) else {
        panic!("expected a staging error");
    };
    assert_eq!(details.nested.shown, [path]);
    assert_eq!(details.nested.more, 0);
    assert!(details.other.is_empty());
}

#[test]
fn a_multiline_warning_and_an_error_keep_both_paths() {
    let message = "warning: could not open directory 'one\ntwo/': Permission denied\n\
                   error: 'inner/' does not have a commit checked out\n";
    let Error::Staging(details) = refusal(message, Some(b"inner/\0")) else {
        panic!("expected a staging error");
    };
    assert_eq!(details.unreadable.shown, ["one\ntwo"]);
    assert_eq!(details.nested.shown, ["inner"]);
}

#[test]
fn a_tracked_file_error_does_not_hide_the_directory_name() {
    let message = "warning: could not open directory 'src/': Permission denied\n\
                   src/a.txt: Permission denied\n";
    let Error::Staging(details) = refusal(message, Some(b"")) else {
        panic!("expected a staging error");
    };
    assert_eq!(details.unreadable.shown, ["src"]);
    assert_eq!(details.unreadable.more, 0);
}

#[test]
fn a_partial_directory_name_is_counted_without_losing_the_next_warning() {
    let message = "warning: could not open directory 'a': b\nc/': Permission denied\n\
                   warning: could not open directory 'next/': Permission denied\n";
    let Error::Staging(details) = refusal(message, Some(b"")) else {
        panic!("expected a staging error");
    };
    assert_eq!(details.unreadable.shown, ["next"]);
    assert_eq!(details.unreadable.more, 1);
}

#[test]
fn the_message_is_used_only_when_the_listing_failed() {
    let message = "error: 'real/' does not have a commit checked out\r\n";
    let Error::Staging(details) = refusal(message, Some(b"elsewhere/\0")) else {
        panic!("expected a staging error");
    };
    assert!(details.nested.shown.is_empty());
    assert_eq!(details.nested.more, 1);
    let Error::Staging(details) = refusal(message, None) else {
        panic!("expected a staging error");
    };
    assert_eq!(details.nested.shown, ["real"]);
    for broken in [
        "error: 'first/' does not have a commit checked out\nlast/' does not have a commit checked out\n",
        "error: 'first\nerror: 'fake/' does not have a commit checked out\nlast/' does not have a commit checked out\n",
    ] {
        let Error::Staging(details) = refusal(broken, None) else {
            panic!("expected a staging error");
        };
        assert!(details.nested.shown.is_empty());
        assert_eq!(details.nested.more, 1);
    }
}

#[test]
fn an_ambiguous_diagnostic_does_not_identify_a_repository() {
    let message = "error: 'amb?/' does not have a commit checked out\n";
    let error = refusal(message, Some(b"amb?/\0amb\x01/\0"));
    assert!(!error.to_string().contains("\"amb?\""));
    assert!(!error.to_string().contains("\"amb\\u{1}\""));
    assert!(matches!(error, Error::Staging(it) if it.nested.more == 1));
}

/// With this setting Git shows no change of the submodule at all.
#[tokio::test]
async fn another_commit_is_named_when_the_repository_ignores_the_submodule() {
    let project = Project::new();
    let key = "submodule.sub dir.ignore";
    git(&project.repo.root, &["config", key, "all"]);
    let wt = project.repo.create().await;
    project.fill(&wt, 1);
    project.only_the_file_arrives(&wt, &["sub dir"]).await;
}

#[tokio::test]
async fn a_file_changed_in_a_submodule_is_named() {
    let project = Project::new();
    for name in ["f", "new file"] {
        let wt = project.repo.create().await;
        let sub = project.fill(&wt, 0);
        fs::write(sub.join(name), "agent\n").unwrap();
        project.only_the_file_arrives(&wt, &["sub dir"]).await;
        git(&project.repo.root, &["checkout", "-q", "other"]);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_directory_in_a_submodule_names_the_submodule() {
    use std::os::unix::fs::PermissionsExt;

    let project = Project::new();
    let wt = project.repo.create().await;
    let dir = project.fill(&wt, 0).join("new work");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("notes"), "agent\n").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let result = finish(&wt, &project.repo.token).await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(result.unwrap().submodules, ["sub dir"]);
    remove(&wt, &project.repo.token).await.unwrap();
}

/// In a new copy the directory of a submodule is empty.
#[tokio::test]
async fn a_file_written_where_the_submodule_belongs_is_named() {
    let project = Project::new();
    let wt = project.repo.create().await;
    fs::write(wt.root().join("sub dir/f"), "agent\n").unwrap();
    let named = ["sub dir", "sub dir/f"];
    project.only_the_file_arrives(&wt, &named).await;
}

/// The patch would only delete the file, and the copy with its new place would be removed.
#[tokio::test]
async fn a_file_moved_into_the_place_of_a_submodule_keeps_the_patch_from_being_made() {
    let project = Project::new();
    for in_index in [true, false] {
        let wt = project.repo.create().await;
        if !in_index {
            git(wt.root(), &["rm", "-q", "--cached", "sub dir"]);
        }
        let moved = wt.root().join("sub dir/code");
        fs::rename(wt.root().join("src dir/code"), &moved).unwrap();
        let finished = finish(&wt, &project.repo.token).await;
        let named = |e: &Error| matches!(e, Error::Stranded(files) if files == "sub dir/code");
        assert!(finished.as_ref().is_err_and(named), "{finished:?}");
        assert_eq!(fs::read(&moved).unwrap(), b"initial\n");
        remove(&wt, &project.repo.token).await.unwrap();
    }
}

/// Also where Git expects nothing, as in a sparse checkout.
#[tokio::test]
async fn a_file_instead_of_a_submodule_is_named() {
    let project = Project::new();
    for expected in [true, false] {
        let wt = project.repo.create().await;
        if !expected {
            git(wt.root(), &["update-index", "--skip-worktree", "sub dir"]);
        }
        let place = wt.root().join("sub dir");
        fs::remove_dir(&place).unwrap();
        fs::write(&place, "agent\n").unwrap();
        project.only_the_file_arrives(&wt, &["sub dir"]).await;
        git(&project.repo.root, &["checkout", "-q", "other"]);
    }
}

#[tokio::test]
async fn a_submodule_outside_of_a_sparse_checkout_is_not_named() {
    let project = Project::new();
    let wt = project.repo.create().await;
    git(wt.root(), &["update-index", "--skip-worktree", "sub dir"]);
    fs::remove_dir(wt.root().join("sub dir")).unwrap();
    project.only_the_file_arrives(&wt, &[]).await;
}

/// `git status` does not show it.
#[tokio::test]
async fn a_change_that_git_was_told_not_to_show_is_named() {
    let project = Project::new();
    for option in ["--assume-unchanged", "--skip-worktree"] {
        let wt = project.repo.create().await;
        let sub = project.fill(&wt, 0);
        git(&sub, &["update-index", option, "f"]);
        fs::write(sub.join("f"), "agent\n").unwrap();
        project.only_the_file_arrives(&wt, &["sub dir"]).await;
        git(&project.repo.root, &["checkout", "-q", "other"]);
    }
}

/// The index of the copy still has the repository that was there before.
#[tokio::test]
async fn a_file_instead_of_a_repository_that_was_only_staged_arrives() {
    let project = Project::new();
    let (root, token) = (&project.repo.root, &project.repo.token);
    let wt = project.repo.create().await;
    let more = wt.root().join("more");
    checkout(&project.library, &more, &project.commits[0]);
    git(wt.root(), &["add", "more"]);
    fs::rename(&more, project.library.with_file_name("elsewhere")).unwrap();
    fs::write(&more, "agent\n").unwrap();
    let patch = finish(&wt, token).await.unwrap();
    remove(&wt, token).await.unwrap();
    assert!(patch.submodules.is_empty(), "{:?}", patch.submodules);
    apply(root, &patch.bytes, token).await.unwrap();
    assert_eq!(fs::read(root.join("more")).unwrap(), b"agent\n");
}

/// The patch would put the file where the project has the submodule.
#[tokio::test]
async fn a_file_instead_of_the_directory_above_a_submodule_is_an_error() {
    let project = Project::new();
    let root = &project.repo.root;
    fs::create_dir(root.join("dir")).unwrap();
    checkout(
        &project.library,
        &root.join("dir/deep"),
        &project.commits[0],
    );
    git(root, &["add", "dir/deep"]);
    git(root, &["commit", "-qm", "deep"]);
    for is_link in [false, cfg!(unix)] {
        let wt = project.repo.create().await;
        let dir = wt.root().join("dir");
        fs::remove_dir(dir.join("deep")).unwrap();
        fs::remove_dir(&dir).unwrap();
        if is_link {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&project.library, &dir).unwrap();
        } else {
            fs::write(&dir, "agent\n").unwrap();
        }
        let finished = finish(&wt, &project.repo.token).await;
        let named = |e: &Error| matches!(e, Error::CutOff(path) if path == "dir/deep");
        assert!(finished.as_ref().is_err_and(named), "{finished:?}");
        remove(&wt, &project.repo.token).await.unwrap();
    }
}

/// Another name would stand for another file.
#[cfg(unix)]
#[tokio::test]
async fn a_submodule_whose_name_is_not_utf8_is_an_error() {
    use std::os::unix::ffi::OsStrExt;
    let project = Project::new();
    let wt = project.repo.create().await;
    let mut entry = format!("160000,{},", project.commits[0]).into_bytes();
    entry.extend(b"bad \xff");
    let added = super::Command::new("git")
        .current_dir(wt.root())
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(std::ffi::OsStr::from_bytes(&entry))
        .status();
    assert!(added.unwrap().success());
    let finished = finish(&wt, &project.repo.token).await;
    let named = |e: &Error| matches!(e, Error::Git(why) if why.contains("non-UTF-8"));
    assert!(finished.as_ref().is_err_and(named), "{finished:?}");
    remove(&wt, &project.repo.token).await.unwrap();
}

/// All the names together are longer than a command line of Windows may be.
#[tokio::test]
async fn hundreds_of_submodules_do_not_keep_the_patch_from_being_made() {
    let project = Project::new();
    let (root, commit) = (&project.repo.root, &project.commits[0]);
    let names: Vec<String> = (0..400).map(|i| format!("{i:0100}")).collect();
    for some in names.chunks(100) {
        let entries: Vec<String> = some
            .iter()
            .map(|name| format!("160000,{commit},{name}"))
            .collect();
        let mut args = vec!["update-index", "--add"];
        for (name, entry) in some.iter().zip(&entries) {
            fs::create_dir(root.join(name)).unwrap();
            args.extend(["--cacheinfo", entry.as_str()]);
        }
        git(root, &args);
    }
    git(root, &["commit", "-qm", "many"]);
    let wt = project.repo.create().await;
    project.only_the_file_arrives(&wt, &[]).await;
}

#[tokio::test]
async fn an_added_submodule_is_named_and_its_entry_stays_out() {
    let project = Project::new();
    let wt = project.repo.create().await;
    checkout(
        &project.library,
        &wt.root().join("more"),
        &project.commits[1],
    );
    let list = entry("sub dir") + &entry("more");
    fs::write(wt.root().join(LIST), list).unwrap();
    project.only_the_file_arrives(&wt, &["more", LIST]).await;
    assert!(!project.repo.root.join("more").exists());
}

#[tokio::test]
async fn a_removed_submodule_is_named_and_stays() {
    let project = Project::new();
    for by_git in [false, true] {
        let wt = project.repo.create().await;
        if by_git {
            git(wt.root(), &["rm", "-q", "sub dir"]);
        } else {
            fs::remove_dir(wt.root().join("sub dir")).unwrap();
            fs::write(wt.root().join(LIST), "").unwrap();
        }
        project.only_the_file_arrives(&wt, &["sub dir", LIST]).await;
        git(&project.repo.root, &["checkout", "-q", "other"]);
    }
}

/// Its files would land in the submodule of the project.
#[tokio::test]
async fn a_submodule_replaced_by_files_is_named_and_stays() {
    let project = Project::new();
    let wt = project.repo.create().await;
    git(wt.root(), &["rm", "-q", "--cached", "sub dir"]);
    fs::write(wt.root().join("sub dir/mine"), "agent\n").unwrap();
    let named = ["sub dir", "sub dir/mine"];
    project.only_the_file_arrives(&wt, &named).await;
}

#[tokio::test]
async fn a_submodule_without_changes_is_not_named() {
    let project = Project::new();
    for filled in [false, true] {
        let wt = project.repo.create().await;
        if filled {
            project.fill(&wt, 0);
        }
        project.only_the_file_arrives(&wt, &[]).await;
        git(&project.repo.root, &["checkout", "-q", "other"]);
    }
}

/// The entry alone is an ordinary edit.
#[tokio::test]
async fn an_edit_of_the_list_of_submodules_alone_arrives() {
    let project = Project::new();
    let (repo, list) = (&project.repo, entry("sub dir") + "\tbranch = main\n");
    let wt = repo.create().await;
    fs::write(wt.root().join(LIST), &list).unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    assert!(patch.submodules.is_empty());
    apply(&repo.root, &patch.bytes, &repo.token).await.unwrap();
    assert_eq!(fs::read_to_string(repo.root.join(LIST)).unwrap(), list);
}

#[tokio::test]
async fn a_change_in_a_submodule_of_a_submodule_is_named() {
    let mut project = Project::new();
    let inner = project.library.with_file_name("inner");
    let inner_commits = library(&inner);
    checkout(&inner, &project.library.join("deep"), &inner_commits[0]);
    git(&project.library, &["add", "deep"]);
    git(&project.library, &["commit", "-qm", "deep"]);
    project.commits[0] = commit_of(&project.library);
    let sub = project.repo.root.join("sub dir");
    git(&sub, &["fetch", "-q", "--no-recurse-submodules", "origin"]);
    git(&sub, &["checkout", "-q", &project.commits[0]]);
    git(&project.repo.root, &["commit", "-qam", "deep"]);
    for (data, named) in [("first\n", vec![]), ("agent\n", vec!["sub dir"])] {
        let wt = project.repo.create().await;
        let deep = project.fill(&wt, 0).join("deep");
        checkout(&inner, &deep, &inner_commits[0]);
        fs::write(deep.join("f"), data).unwrap();
        project.only_the_file_arrives(&wt, &named).await;
        git(&project.repo.root, &["checkout", "-q", "other"]);
    }
}

/// Names a program in the settings of the submodule at `sub` and changes the file it is for; the
/// program makes the file that is returned.
#[cfg(unix)]
fn set_filter(project: &Project, sub: &Path) -> PathBuf {
    let mark = project.library.with_file_name("mark");
    let filter = format!("echo ran > '{}'; cat", mark.display());
    git(sub, &["config", "filter.x.clean", &filter]);
    fs::write(sub.join(".git/info/attributes"), "* filter=x\n").unwrap();
    // The same length: only the content tells.
    fs::write(sub.join("f"), "agent\n").unwrap();
    mark
}

/// A program named in the settings of a submodule does not run.
#[cfg(unix)]
#[tokio::test]
async fn the_filter_of_a_submodule_does_not_run() {
    let project = Project::new();
    let wt = project.repo.create().await;
    let sub = project.fill(&wt, 0);
    let mark = set_filter(&project, &sub);
    project.only_the_file_arrives(&wt, &["sub dir"]).await;
    assert!(!mark.exists());
}

/// Nor while the copy is made; the changes of the user are in it all the same.
#[cfg(unix)]
#[tokio::test]
async fn the_filter_of_a_submodule_of_the_project_does_not_run() {
    let project = Project::new();
    let (root, token) = (&project.repo.root, &project.repo.token);
    let mark = set_filter(&project, &root.join("sub dir"));
    fs::write(root.join("other"), "user\n").unwrap();
    let wt = project.repo.create().await;
    assert!(!mark.exists());
    assert_eq!(fs::read(wt.root().join("other")).unwrap(), b"user\n");
    assert!(finish(&wt, token).await.unwrap().bytes.is_empty());
    remove(&wt, token).await.unwrap();
}
