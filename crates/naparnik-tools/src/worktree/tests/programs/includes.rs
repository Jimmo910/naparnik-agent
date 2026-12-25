#![cfg(test)]
//! Files that the settings of a repository include, with a real Git. The includes that are accepted
//! and those that are refused differ only in the place or in what the file holds.
use super::*;
use crate::git_include::MAX_INCLUDES;
use crate::worktree::{self, git::Git, named};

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

/// Asserts that a plain Git in `dir` takes `value` for `key` from an included file.
fn holds(dir: &Path, key: &str, value: &str) {
    let found = git(dir, &["config", "--get", key]);
    assert_eq!(String::from_utf8(found).unwrap().trim(), value);
}

/// What `actions/checkout` writes: a file in the temporary directory of the runner, for the project
/// and for its worktrees, and the same for a container, where these paths are others.
#[tokio::test]
async fn the_includes_of_github_actions_are_accepted() {
    const NAME: &str = "git-credentials-00000000-0000-4000-8000-000000000001.config";
    let repo = Repo::new();
    let temp = repo.mark("_temp");
    fs::create_dir(&temp).unwrap();
    let file = temp.join(NAME);
    let access = "[http \"https://example.com/\"]\n\textraheader = X-Test: none\n";
    fs::write(&file, access).unwrap();
    let git_dir = git(&repo.root, &["rev-parse", "--absolute-git-dir"]);
    let git_dir = String::from_utf8(git_dir).unwrap().replace('\\', "/");
    let in_container = format!("/github/runner_temp/{NAME}");
    for (dir, file) in [
        (git_dir.trim(), file.to_str().unwrap()),
        ("/github/workspace/.git", in_container.as_str()),
    ] {
        repo.config(&format!("includeIf.gitdir:{dir}.path"), file);
        repo.config(&format!("includeIf.gitdir:{dir}/worktrees/*.path"), file);
    }
    repo.use_copies().await;
    let key = "http.https://example.com/.extraheader";
    holds(&repo.root, key, "X-Test: none");
    holds(&repo.add_control(&[]), key, "X-Test: none");
}

/// What the runner of GitLab CI writes: a file in a directory beside the project.
#[tokio::test]
async fn the_include_of_gitlab_ci_is_accepted() {
    let repo = Repo::new();
    let mut dir = repo.root.clone().into_os_string();
    dir.push(".tmp");
    let dir = PathBuf::from(dir);
    fs::create_dir(&dir).unwrap();
    let file = dir.join(".gitlab-runner.ext.conf");
    let access = "[credential \"https://example.com\"]\n\tusername = ci\n";
    fs::write(&file, access).unwrap();
    repo.config("include.path", file.to_str().unwrap());
    repo.use_copies().await;
    let key = "credential.https://example.com.username";
    holds(&repo.root, key, "ci");
    // Where commands may write there, it is not.
    let closed = Closed {
        writable: vec![dir],
        ..Closed::default()
    };
    let made = repo.create_with(&closed).await;
    assert!(is_include(&made, file.to_str().unwrap()), "{made:?}");
}

/// The file holds only for the copy, and Git starts itself there while it makes one.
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
    let program = program(&repo.root, &Closed::default()).unwrap();
    let opened = Git::open(&program, &repo.root, &repo.token).await.unwrap();
    let enabled = opened.line(&["config", "--get", "hook.mark.enabled"]).await;
    assert_eq!(enabled.unwrap(), "false");
    if knows_hooks("hooks_of_an_included_file_do_not_run") {
        repo.add_control(&[]);
        assert!(repo.mark("ran").exists());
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
        ..Closed::default()
    };
    let original = Closed {
        original: Some(open),
        ..Closed::default()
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

/// Everything that is done with a repository and its copies has the data of the program closed.
#[tokio::test]
async fn an_included_file_in_the_data_of_the_program_is_refused_by_all() {
    let repo = Repo::new();
    let (root, parent, token) = (&repo.root, &repo.parent, &repo.token);
    let data = repo.mark("data");
    fs::create_dir(&data).unwrap();
    fs::write(data.join("shared.cfg"), ORDINARY).unwrap();
    let closed = Closed {
        data,
        ..Closed::default()
    };
    let wt = worktree::create(root, parent, &closed, token).await;
    let wt = wt.unwrap();
    let copy = named::find(root, root, parent, "fix", &closed).await;
    let copy = copy.unwrap();
    copy.make(pending()).await.unwrap();
    for file in ["../../data/shared.cfg", "../../data/none.cfg"] {
        repo.config("include.path", file);
        repo.create_with(&Closed::default()).await.unwrap();
        let checked = worktree::check(root, parent, &closed).await;
        let found = named::find(root, root, parent, "fix", &closed).await;
        let fits = worktree::check_apply(root, root, b"", &closed, token).await;
        let applied = worktree::apply(root, root, b"", &closed, token).await;
        let stale = worktree::remove_stale(root, parent, wt.id(), &closed, token).await;
        for (step, result) in [
            ("check", checked),
            ("create", repo.create_with(&closed).await),
            ("find", found.map(|_| ())),
            ("check_apply", fits),
            ("apply", applied),
            ("finish", finish(&wt, token).await.map(|_| ())),
            ("remove", remove(&wt, token).await),
            ("remove_stale", stale),
            ("left", copy.left().await.map(|_| ())),
            ("remove of a named copy", copy.remove().await.map(|_| ())),
        ] {
            assert!(is_include(&result, file), "{step}: {result:?}");
        }
        repo.drop_config("include.path");
    }
    remove(&wt, token).await.unwrap();
    assert!(copy.remove().await.unwrap());
}

/// Git copies these settings into the copy, where a relative path begins elsewhere.
#[tokio::test]
async fn a_relative_include_in_the_settings_of_a_worktree_is_refused() {
    let repo = Repo::new();
    let shared = repo.outside("shared.cfg", ORDINARY);
    repo.config("extensions.worktreeConfig", "true");
    let include = |file: &str| {
        let args = ["config", "--worktree", "include.path", file];
        git(&repo.root, &args);
    };
    include(&shared);
    holds(&repo.root, "core.abbrev", "12");
    repo.use_copies().await;
    for file in ["../../shared.cfg", "../../none.cfg"] {
        include(file);
        let expected = SettingsError::Include(file.to_owned());
        repo.is_refused(|error| *error == expected).await;
    }
    include("../../shared.cfg");
    holds(&repo.root, "core.abbrev", "12");
}

/// Also when none of the files is there, and when only Git knows where they would be.
#[tokio::test]
async fn a_repository_with_too_many_includes_is_refused() {
    let include = |file: &str, count| format!("[include]\n\tpath = {file}\n").repeat(count);
    let repo = Repo::new();
    repo.add_settings(&include("../../none.cfg", MAX_INCLUDES));
    repo.create_with(&Closed::default()).await.unwrap();
    repo.add_settings(&include("../../none.cfg", 1));
    let is_many = |error: &SettingsError| *error == SettingsError::ManyIncludes;
    repo.is_refused(is_many).await;
    let repo = Repo::new();
    repo.add_settings(&include("~/none.cfg", 2_000));
    repo.is_refused(is_many).await;
}

/// The other name is in the project, where commands may write.
#[tokio::test]
async fn an_included_file_with_another_name_is_refused() {
    let repo = Repo::new();
    let shared = repo.outside("shared.cfg", ORDINARY);
    let other = repo.root.join("notes");
    repo.config("include.path", &shared);
    fs::hard_link(&shared, &other).unwrap();
    let expected = SettingsError::Shared(Path::new(&shared).canonicalize().unwrap());
    repo.is_refused(|error| *error == expected).await;
    fs::remove_file(&other).unwrap();
    repo.create_with(&Closed::default()).await.unwrap();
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
    let verified = verify(&program, &repo.root, &repo.root, &patch, &repo.token).await;
    verified.unwrap();
    repo.outside("shared.cfg", &repo.filter());
    let verified = verify(&program, &repo.root, &repo.root, &patch, &repo.token).await;
    let Err(Error::Unverified(why)) = verified else {
        panic!("{verified:?}");
    };
    assert!(is_filter(Err(*why), "filter.mark"));
    assert!(!repo.mark("ran").exists());
}
