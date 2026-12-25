#![cfg(test)]
//! Files that the settings of a repository include, with a real Git. The includes that are accepted
//! and those that are refused differ only in the place or in what the file holds.
use super::*;

/// Holds in a copy, not in the project.
const OF_COPIES: &str = "includeIf.gitdir:worktrees/*.path";

/// Holds nowhere here.
const NEVER: &str = "includeIf.onbranch:none.path";

const ORDINARY: &str = "[core]\n\tabbrev = 12\n";

impl Repo {
    /// Writes a file outside of the project and gives its path.
    fn outside(&self, name: &str, text: &str) -> String {
        let file = self.mark(name);
        fs::write(&file, text).unwrap();
        file.to_str().unwrap().to_owned()
    }

    fn drop_config(&self, key: &str) {
        git(&self.root, &["config", "--unset", key]);
    }

    /// The settings of a filter "mark" that creates [`Self::mark`] `ran`.
    fn filter(&self) -> String {
        let clean = format!("{}; cat", self.touch("ran"));
        format!("[filter \"mark\"]\n\tclean = \"{clean}\"\n")
    }

    /// The refusal to make a copy with other directories `closed`.
    async fn create_with(&self, closed: &Closed) -> Result<()> {
        let made = crate::worktree::create(&self.root, &self.parent, closed, &self.token).await;
        match made {
            Ok(wt) => remove(&wt, &self.token).await,
            Err(error) => Err(error),
        }
    }
}

/// Also one that such a file includes, one for the copies alone, and one that is not there.
#[tokio::test]
async fn a_file_outside_of_the_project_is_accepted() {
    let repo = Repo::new();
    let shared = repo.outside("shared.cfg", ORDINARY);
    repo.outside("outer.cfg", "[include]\n\tpath = shared.cfg\n");
    repo.outside("empty.cfg", "");
    for (key, file) in [
        ("include.path", shared.as_str()),
        ("include.path", "../../shared.cfg"),
        ("include.path", "../../outer.cfg"),
        ("include.path", "../../empty.cfg"),
        ("include.path", "../../none.cfg"),
        (OF_COPIES, shared.as_str()),
        (NEVER, "../../outer.cfg"),
    ] {
        repo.config(key, file);
        repo.use_copies().await;
        repo.drop_config(key);
    }
}

/// The includes that GitHub Actions and GitLab CI write: a file beside the project, for the project
/// and for its worktrees, and one in a container that is not there.
#[tokio::test]
async fn the_includes_of_ci_are_accepted() {
    let repo = Repo::new();
    let access = "[http \"https://example.com/\"]\n\textraheader = X-Test: none\n";
    let shared = repo.outside("access.config", access);
    let git_dir = repo.root.join(".git").to_str().unwrap().replace('\\', "/");
    for (dir, file) in [
        (git_dir.as_str(), shared.as_str()),
        (
            "/github/workspace/.git",
            "/github/runner_temp/access.config",
        ),
    ] {
        repo.config(&format!("includeIf.gitdir:{dir}.path"), file);
        repo.config(&format!("includeIf.gitdir:{dir}/worktrees/*.path"), file);
    }
    repo.config("include.path", &shared);
    repo.use_copies().await;
}

/// Hooks of the settings are known to git 2.54 and later. The file holds only for the copy, and Git
/// starts itself there while it makes one.
#[tokio::test]
async fn hooks_of_an_included_file_do_not_run() {
    let repo = Repo::new();
    let events = "\tevent = post-checkout\n\tevent = reference-transaction\n";
    let command = format!("{}; true", repo.touch("ran"));
    let hook = format!("[hook \"mark\"]\n{events}\tcommand = \"{command}\"\n");
    let shared = repo.outside("shared.cfg", &hook);
    repo.config(OF_COPIES, &shared);
    repo.use_copies().await;
    assert!(!repo.mark("ran").exists());
    repo.add_control(&[]);
    if !repo.mark("ran").exists() {
        let _ = writeln!(
            std::io::stderr(),
            "not proven: this git runs no hooks of the settings"
        );
    }
}

/// The file itself is outside, and what it includes is in the project.
#[tokio::test]
async fn an_included_file_that_leads_into_the_project_is_refused() {
    let repo = Repo::new();
    let project = repo.root.file_name().unwrap().to_str().unwrap();
    fs::write(repo.root.join("inner.cfg"), ORDINARY).unwrap();
    for name in ["inner.cfg", "later.cfg"] {
        let file = format!("{project}/{name}");
        for section in ["include", "includeIf \"onbranch:none\""] {
            repo.outside("outer.cfg", &format!("[{section}]\n\tpath = {file}\n"));
            let expected = SettingsError::Include(file.clone());
            for key in ["include.path", OF_COPIES, NEVER] {
                repo.config(key, "../../outer.cfg");
                repo.is_refused(|error| *error == expected).await;
                repo.drop_config(key);
            }
        }
    }
}

#[tokio::test]
async fn a_filter_of_an_included_file_is_refused() {
    let repo = Repo::new();
    fs::write(repo.root.join(".gitattributes"), "other filter=mark\n").unwrap();
    fs::write(repo.root.join("other"), "mine, longer\n").unwrap();
    let shared = repo.outside("shared.cfg", &repo.filter());
    let expected = SettingsError::Filter("filter.mark".to_owned());
    for key in ["include.path", OF_COPIES, NEVER] {
        repo.config(key, &shared);
        repo.is_refused(|error| *error == expected).await;
        repo.drop_config(key);
    }
    assert!(!repo.mark("ran").exists());
    repo.config("include.path", &shared);
    git(&repo.root, &["diff"]);
    assert!(repo.mark("ran").exists());
}

/// Whether the file is there or not: in a directory that commands may write, in the original of the
/// project, and among the copies.
#[tokio::test]
async fn an_included_file_that_commands_may_write_is_refused() {
    let repo = Repo::new();
    let open = repo.mark("open");
    fs::create_dir(&open).unwrap();
    fs::write(open.join("shared.cfg"), ORDINARY).unwrap();
    let writable = Closed {
        writable: vec![open.clone()],
        original: None,
    };
    let original = Closed {
        writable: Vec::new(),
        original: Some(open),
    };
    for file in ["../../open/shared.cfg", "../../open/none.cfg"] {
        repo.config("include.path", file);
        repo.create_with(&Closed::default()).await.unwrap();
        for closed in [&writable, &original] {
            let made = repo.create_with(closed).await;
            assert!(is_include(&made, file), "{made:?}");
        }
    }
    let among = repo.parent.join("none.cfg");
    let among = among.to_str().unwrap();
    repo.config("include.path", among);
    let made = repo.create_with(&Closed::default()).await;
    assert!(is_include(&made, among), "{made:?}");
}

/// The included file is read again before the files of an applied patch are compared with it.
#[tokio::test]
async fn an_applied_patch_is_not_compared_under_new_included_settings() {
    let repo = Repo::new();
    let patch = patch_with_attributes(&repo, "text\n").await;
    let shared = repo.outside("shared.cfg", ORDINARY);
    repo.config("include.path", &shared);
    apply(&repo.root, &patch, &repo.token).await.unwrap();
    let program = program(&repo.root, &Closed::default()).unwrap();
    let verified = verify(&program, &repo.root, &patch, &repo.token).await;
    verified.unwrap();
    repo.outside("shared.cfg", &repo.filter());
    let verified = verify(&program, &repo.root, &patch, &repo.token).await;
    let Err(Error::Unverified(why)) = verified else {
        panic!("{verified:?}");
    };
    assert!(is_filter(Err(*why), "filter.mark"));
    assert!(!repo.mark("ran").exists());
}
