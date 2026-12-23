#![cfg(test)]
//! A change of a submodule is left out of the patch and named; everything else arrives.
use super::{Path, PathBuf, Repo, Worktree, apply, finish, fs, git, remove};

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

/// In a new copy the directory of a submodule is empty.
#[tokio::test]
async fn a_file_written_where_the_submodule_belongs_is_named() {
    let project = Project::new();
    let wt = project.repo.create().await;
    fs::write(wt.root().join("sub dir/f"), "agent\n").unwrap();
    project.only_the_file_arrives(&wt, &["sub dir"]).await;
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
    project.only_the_file_arrives(&wt, &["sub dir"]).await;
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

/// A program named in the settings of a submodule does not run.
#[cfg(unix)]
#[tokio::test]
async fn the_filter_of_a_submodule_does_not_run() {
    let project = Project::new();
    let wt = project.repo.create().await;
    let sub = project.fill(&wt, 0);
    let mark = project.library.with_file_name("mark");
    let filter = format!("echo ran > '{}'; cat", mark.display());
    git(&sub, &["config", "filter.x.clean", &filter]);
    fs::write(sub.join(".git/info/attributes"), "* filter=x\n").unwrap();
    // The same length: only the content tells.
    fs::write(sub.join("f"), "agent\n").unwrap();
    project.only_the_file_arrives(&wt, &["sub dir"]).await;
    assert!(!mark.exists());
}
