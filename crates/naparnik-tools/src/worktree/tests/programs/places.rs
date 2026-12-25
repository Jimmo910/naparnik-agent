#![cfg(test)]
//! Where the settings of a repository may lie, with a real Git.
use super::*;

impl Repo {
    /// Moves `.git` to `store` in the directory of the test.
    fn move_git(&self, store: &str) -> PathBuf {
        let store = self.root.with_file_name(store);
        fs::rename(self.root.join(".git"), &store).unwrap();
        store
    }

    /// A worktree that the user has made.
    fn linked(&self) -> PathBuf {
        let linked = self.root.with_file_name("linked");
        let add = ["worktree", "add", "-q", "--detach"];
        let path = linked.to_str().unwrap();
        git(&self.root, &[add.as_slice(), &[path]].concat());
        linked
    }

    fn write_git(&self, text: &str) {
        fs::write(self.root.join(".git"), text).unwrap();
    }

    /// No copy of either kind is made, and no patch is applied.
    pub(super) async fn is_refused(&self, expected: impl Fn(&SettingsError) -> bool) {
        let made = create(&self.root, &self.parent, &self.token).await;
        let named = self.make_named(&self.root).await;
        let applied = apply(&self.root, b"", &self.token).await;
        for result in [made.map(|_| ()), named, applied] {
            let refused = matches!(&result, Err(Error::Settings(error)) if expected(error));
            assert!(refused, "{result:?}");
        }
        assert!(self.has_no_copies());
    }

    /// The work of an agent in a copy of `project` arrives there; a named copy is made and removed.
    async fn copies_work_in(&self, project: &Path) {
        let wt = create(project, &self.parent, &self.token).await.unwrap();
        fs::write(wt.root().join("other"), "agent\n").unwrap();
        let patch = finish(&wt, &self.token).await.unwrap();
        remove(&wt, &self.token).await.unwrap();
        apply(project, &patch.bytes, &self.token).await.unwrap();
        assert_eq!(fs::read(project.join("other")).unwrap(), b"agent\n");
        self.make_named(project).await.unwrap();
        let copy = find(project, project, &self.parent, "fix").await.unwrap();
        assert!(copy.remove().await.unwrap());
        assert!(self.has_no_copies());
    }
}

/// `path` for a file of Git, on Windows too.
fn written(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

fn is_elsewhere(error: &SettingsError, place: &Path) -> bool {
    matches!(error, SettingsError::Elsewhere(it) if *it == place.canonicalize().unwrap())
}

/// The common directory holds the settings, and here it is an ordinary directory of the project.
#[tokio::test]
async fn a_common_directory_in_the_project_is_refused() {
    let repo = Repo::new();
    repo.config("core.fsmonitor", &format!("{}; false", repo.touch("ran")));
    let store = repo.root.join("store");
    fs::rename(repo.root.join(".git"), &store).unwrap();
    let own = repo.root.join(".git");
    fs::create_dir(&own).unwrap();
    for file in ["HEAD", "index"] {
        fs::copy(store.join(file), own.join(file)).unwrap();
    }
    fs::write(own.join("commondir"), "../store\n").unwrap();
    repo.is_refused(|error| is_elsewhere(error, &store)).await;
    assert!(!repo.mark("ran").exists());
    // A plain Git takes the settings from there.
    git(&repo.root, &["status"]);
    assert!(repo.mark("ran").exists());
}

#[tokio::test]
async fn a_git_directory_that_commands_may_write_is_refused() {
    let repo = Repo::new();
    let store = repo.move_git("store");
    repo.write_git(&format!("gitdir: {}\n", written(&store)));
    let closed = Closed {
        writable: vec![store.parent().unwrap().to_owned()],
        ..Closed::default()
    };
    let made = crate::worktree::create(&repo.root, &repo.parent, &closed, &repo.token).await;
    let refused = matches!(&made, Err(Error::Settings(error)) if is_elsewhere(error, &store));
    assert!(refused, "{made:?}");
    assert!(repo.has_no_copies());
}

/// `git init --separate-git-dir`, and a worktree that the user has made.
#[tokio::test]
async fn a_git_directory_outside_of_the_project_is_accepted() {
    let repo = Repo::new();
    let store = repo.move_git("store");
    repo.write_git(&format!("gitdir: {}\n", written(&store)));
    repo.copies_work_in(&repo.root).await;

    let repo = Repo::new();
    repo.copies_work_in(&repo.linked()).await;
}

/// `TMPDIR` is a directory that commands write in: the main repository of a worktree is refused
/// there, a project that lies in it is not. The test starts itself with that variable.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_repository_in_the_temporary_directory_is_refused_unless_it_is_the_project() {
    const CHILD: &str = "NAPARNIK_TEST_TEMP";
    const NAME: &str = "worktree::tests::programs::places::\
        a_repository_in_the_temporary_directory_is_refused_unless_it_is_the_project";
    if std::env::var_os(CHILD).is_none() {
        let temp = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", NAME]).env(CHILD, "1");
        let out = child.env("TMPDIR", temp.path()).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let repo = Repo::new();
    let linked = repo.linked();
    let closed = Closed {
        writable: vec![std::env::temp_dir()],
        ..Closed::default()
    };
    let made = crate::worktree::create(&linked, &repo.parent, &closed, &repo.token).await;
    let common = repo.root.join(".git").canonicalize().unwrap();
    let expected = SettingsError::Temporary(common);
    let refused = matches!(&made, Err(Error::Settings(error)) if *error == expected);
    assert!(refused, "{made:?}");
    assert!(repo.has_no_copies());
    let made = crate::worktree::create(&repo.root, &repo.parent, &closed, &repo.token).await;
    remove(&made.unwrap(), &repo.token).await.unwrap();
}

/// What is written to a file by one of its names is there by the other too.
#[tokio::test]
async fn settings_with_another_name_are_refused() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let root = repo.root.canonicalize().unwrap();
    let (config, other) = (root.join(".git").join("config"), root.join("notes"));
    fs::hard_link(&config, &other).unwrap();
    let expected = SettingsError::Shared(config);
    remove(&wt, &repo.token).await.unwrap();
    assert!(!wt.root().exists());
    repo.is_refused(|error| *error == expected).await;
    fs::remove_file(&other).unwrap();
    repo.copies_work_in(&repo.root).await;
}

/// The patch would fit in the other directory too.
#[tokio::test]
async fn a_patch_goes_only_into_the_top_of_the_caller() {
    let repo = Repo::new();
    let patch = patch_with_attributes(&repo, "text\n").await;
    let elsewhere = repo.mark("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::write(elsewhere.join("other"), "original\n").unwrap();
    repo.config("core.worktree", elsewhere.to_str().unwrap());
    let top = elsewhere.canonicalize().unwrap();
    let checked = check_apply(&repo.root, &patch, &repo.token).await;
    let applied = apply(&repo.root, &patch, &repo.token).await;
    for result in [checked, applied] {
        let refused = matches!(&result, Err(Error::OtherTop(found)) if *found == top);
        assert!(refused, "{result:?}");
    }
    let file = |dir: &Path| fs::read(dir.join("other")).unwrap();
    assert_eq!(file(&elsewhere), b"original\n");
    git(&repo.root, &["config", "--unset", "core.worktree"]);
    apply(&repo.root, &patch, &repo.token).await.unwrap();
    assert_eq!(file(&repo.root), b"agent\n");
}

/// Names that some file system takes for `.git`, also when the repository allows them.
#[tokio::test]
async fn nothing_is_written_under_another_name_of_the_git_directory() {
    for (key, dir) in [
        ("core.protectNTFS", "git~1"),
        ("core.protectHFS", ".g\u{200c}it"),
    ] {
        let repo = Repo::new();
        let root = &repo.root;
        repo.config(key, "false");
        let patch = format!(
            "diff --git a/{dir}/new b/{dir}/new\nnew file mode 100644\n--- /dev/null\n\
             +++ b/{dir}/new\n@@ -0,0 +1 @@\n+x\n"
        );
        let applied = apply(root, patch.as_bytes(), &repo.token).await;
        let is_invalid = |why: &str| why.contains("invalid path");
        let refused = matches!(&applied, Err(Error::Conflict(why)) if is_invalid(why));
        assert!(refused, "{key}: {applied:?}");
        assert!(!root.join(dir).join("new").exists(), "{key}");
        // A plain Git goes by the setting.
        let file = repo.mark("patch");
        fs::write(&file, patch).unwrap();
        git(root, &["apply", "--check", file.to_str().unwrap()]);

        let blob = git(root, &["rev-parse", "HEAD:other"]);
        let blob = String::from_utf8(blob).unwrap();
        let entry = format!("100644,{},{dir}/new", blob.trim());
        git(root, &["update-index", "--add", "--cacheinfo", &entry]);
        git(root, &["commit", "-qm", "name"]);
        let made = repo.make_named(root).await;
        let refused = matches!(&made, Err(Error::Git(why)) if is_invalid(why));
        assert!(refused, "{key}: {made:?}");
        assert!(repo.has_no_copies(), "{key}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_in_place_of_the_settings_is_refused() {
    let repo = Repo::new();
    repo.config("core.fsmonitor", &format!("{}; false", repo.touch("ran")));
    let config = repo.root.join(".git/config");
    fs::rename(&config, repo.root.join("settings")).unwrap();
    std::os::unix::fs::symlink("../settings", &config).unwrap();
    let link = repo.root.canonicalize().unwrap().join(".git/config");
    let expected = SettingsError::Linked(link);
    repo.is_refused(|error| *error == expected).await;
    assert!(!repo.mark("ran").exists());
    git(&repo.root, &["status"]);
    assert!(repo.mark("ran").exists());
}

/// The directory itself is outside, but the way there may be changed.
#[cfg(unix)]
#[tokio::test]
async fn a_git_directory_behind_a_link_in_the_project_is_refused() {
    let repo = Repo::new();
    let store = repo.move_git("store");
    std::os::unix::fs::symlink(&store, repo.root.join("link")).unwrap();
    repo.write_git("gitdir: link\n");
    let way = repo.root.canonicalize().unwrap().join("link");
    let expected = SettingsError::Elsewhere(way);
    repo.is_refused(|error| *error == expected).await;
    git(&repo.root, &["status"]);
}
