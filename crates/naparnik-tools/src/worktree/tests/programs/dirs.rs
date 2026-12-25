#![cfg(test)]
//! After the check of a repository Git takes the settings, the index and the objects from the
//! directories that were checked, with a real Git.
use super::*;
use crate::worktree::git::{Git, Step};

/// Changes `other` of [`Repo::new`].
const PATCH: &[u8] = b"diff --git a/other b/other\n--- a/other\n+++ b/other\n\
    @@ -1 +1 @@\n-original\n+agent\n";

impl Repo {
    /// Makes the same repository in `store` in the directory of the test. In its settings alone is a
    /// filter for `other`, which creates [`Self::mark`] `ran`.
    fn store_with_filter(&self) -> PathBuf {
        fs::write(self.root.join(".gitattributes"), "other filter=mark\n").unwrap();
        git(&self.root, &["add", "."]);
        git(&self.root, &["commit", "-qm", "attributes"]);
        let store = self.mark("store");
        let clone = ["clone", "-q", "--bare", ".", store.to_str().unwrap()];
        git(&self.root, &clone);
        let config = store.join("config");
        let clean = format!("{}; cat", self.touch("ran"));
        for (key, value) in [
            ("core.bare", "false"),
            ("filter.mark.clean", clean.as_str()),
        ] {
            let args = ["config", "--file", config.to_str().unwrap(), key, value];
            git(&self.root, &args);
        }
        store
    }
}

#[tokio::test]
async fn settings_of_a_common_directory_that_appears_after_the_check_are_not_used() {
    let repo = Repo::new();
    repo.store_with_filter();
    let program = program(&repo.root, &Closed::default()).unwrap();
    let opened = Git::open(&program, &repo.root, &repo.token).await.unwrap();
    fs::write(repo.root.join(".git/commondir"), "../../store\n").unwrap();
    for step in [Step::Check, Step::Apply, Step::Verify] {
        opened.patch(PATCH, step).await.unwrap();
    }
    assert_eq!(fs::read(repo.root.join("other")).unwrap(), b"agent\n");
    assert!(!opened.run(&["stash", "create"]).await.unwrap().is_empty());
    assert!(!repo.mark("ran").exists());
    // A plain Git takes the settings from there.
    git(&repo.root, &["diff"]);
    assert!(repo.mark("ran").exists());
}

/// Git does not ask for the owner any more, whatever the name of a missing file looks like.
#[cfg(unix)]
#[tokio::test]
async fn a_conflict_stays_one_with_any_name_of_a_file() {
    let repo = Repo::new();
    let program = program(&repo.root, &Closed::default()).unwrap();
    let opened = Git::open(&program, &repo.root, &repo.token).await.unwrap();
    let own = repo.root.canonicalize().unwrap();
    let line = "fatal: detected dubious ownership in repository at";
    let name = format!(r"x\n{line} '{}'\nx", own.display());
    let patch = format!(
        "diff --git \"a/{name}\" \"b/{name}\"\n--- \"a/{name}\"\n+++ \"b/{name}\"\n\
         @@ -1 +1 @@\n-original\n+agent\n"
    );
    let checked = opened.patch(patch.as_bytes(), Step::Check).await;
    let said = format!("\n{line}");
    let is_conflict = matches!(&checked, Err(Error::Conflict(why)) if why.contains(&said));
    assert!(is_conflict, "{checked:?}");
}

#[tokio::test]
async fn another_git_file_in_a_copy_after_the_check_is_not_used() {
    let repo = Repo::new();
    let store = repo.store_with_filter();
    let store = store.to_str().unwrap().replace('\\', "/");
    git(&repo.root, &["--git-dir", &store, "read-tree", "HEAD"]);
    let wt = repo.create().await;
    let program = program(&repo.root, &Closed::default()).unwrap();
    let opened = Git::open(&program, wt.root(), &repo.token).await.unwrap();
    let (pointer, kept) = (wt.root().join(".git"), repo.mark("pointer"));
    fs::rename(&pointer, &kept).unwrap();
    fs::write(&pointer, format!("gitdir: {store}\n")).unwrap();
    fs::write(wt.root().join("other"), "agent, longer\n").unwrap();
    assert!(!opened.run(&["diff"]).await.unwrap().is_empty());
    assert!(!repo.mark("ran").exists());
    // A plain Git goes there.
    git(wt.root(), &["diff"]);
    assert!(repo.mark("ran").exists());
    fs::remove_file(&pointer).unwrap();
    fs::rename(&kept, &pointer).unwrap();
    remove(&wt, &repo.token).await.unwrap();
}

/// Git is told to read a file that is not there: nothing is known about the settings in it.
#[tokio::test]
async fn settings_of_a_work_tree_that_git_would_read_have_to_be_there() {
    let repo = Repo::new();
    repo.config("extensions.worktreeConfig", "true");
    let own = repo.root.join(".git").canonicalize().unwrap();
    let is_missing = |error: &SettingsError| {
        let SettingsError::NoWorktreeFile(file) = error else {
            return false;
        };
        let dir = file.parent().and_then(|dir| dir.canonicalize().ok());
        file.ends_with("config.worktree") && dir.as_ref() == Some(&own)
    };
    repo.is_refused(is_missing).await;
    fs::write(own.join("config.worktree"), "").unwrap();
    repo.use_copies().await;
}
