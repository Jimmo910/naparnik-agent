#![cfg(test)]
//! The programs that the settings of a repository name do not run while a copy is made, looked at
//! and removed. Here they only create a file in the directory of the test ([`Repo::mark`]); Git for
//! Windows has the shell for them.
use std::future::pending;
use std::io::Write as _;

use super::super::{git::program, verify};
use super::named::{find, partial_clone};
use super::{Closed, Command, Error, Path, PathBuf, Repo, Result};
use super::{apply, check_apply, create, finish, fs, git, remove};
use crate::git_settings::SettingsError;

mod dirs;
mod includes;
mod places;

/// What the protections of a copy need in the environment of the programs Git starts.
const UNSET: &str = "GIT_CONFIG_PARAMETERS,GIT_CONFIG_GLOBAL,GIT_NO_LAZY_FETCH,GIT_ALLOW_PROTOCOL";

impl Repo {
    fn mark(&self, name: &str) -> PathBuf {
        self.parent.with_file_name(name)
    }

    /// A command for the shell that creates [`Self::mark`].
    fn touch(&self, name: &str) -> String {
        let mark = self.mark(name).display().to_string();
        format!("touch '{}'", mark.replace('\\', "/"))
    }

    fn config(&self, key: &str, value: &str) {
        git(&self.root, &["config", key, value]);
    }

    /// Adds `more` to the settings of the repository.
    fn add_settings(&self, more: &str) {
        let config = self.root.join(".git/config");
        let ordinary = fs::read_to_string(&config).unwrap();
        fs::write(&config, ordinary + more).unwrap();
    }

    /// Makes, looks at and removes a copy of each kind, the one for an agent with a change of the
    /// user.
    async fn use_copies(&self) {
        fs::write(self.root.join("other"), "mine\n").unwrap();
        let wt = self.create().await;
        assert_eq!(fs::read(wt.root().join("other")).unwrap(), b"mine\n");
        fs::write(wt.root().join("other"), "agent\n").unwrap();
        assert_eq!(finish(&wt, &self.token).await.unwrap().files.len(), 1);
        remove(&wt, &self.token).await.unwrap();
        self.make_named(&self.root).await.unwrap();
        let copy = find(&self.root, &self.root, &self.parent, "fix");
        assert!(copy.await.unwrap().remove().await.unwrap());
    }

    async fn make_named(&self, original: &Path) -> Result<()> {
        let copy = find(original, original, &self.parent, "fix").await?;
        copy.make(pending()).await
    }

    /// Adds a copy with a plain Git and the options `with`: a control.
    fn add_control(&self, with: &[&str]) -> PathBuf {
        let path = self.parent.join("control");
        let add = ["worktree", "add", "-q", "--detach", path.to_str().unwrap()];
        git(&self.root, &[with, &add].concat());
        path
    }

    fn has_no_copies(&self) -> bool {
        fs::read_dir(&self.parent)
            .unwrap()
            .all(|entry| entry.unwrap().file_name() == ".remove.lock")
    }
}

fn is_filter(result: Result<()>, name: &str) -> bool {
    matches!(result, Err(Error::Settings(SettingsError::Filter(found))) if found == name)
}

fn is_include(result: &Result<()>, file: &str) -> bool {
    matches!(result, Err(Error::Settings(SettingsError::Include(found))) if found == file)
}

/// Whether a control has to show that hooks of the settings run: git knows them from 2.54 on. With an
/// older one it says that the control of `test` is skipped.
fn knows_hooks(test: &str) -> bool {
    let version = String::from_utf8(git(Path::new("."), &["version"])).unwrap();
    let numbers = version.split(|c: char| !c.is_ascii_digit());
    let mut numbers = numbers.filter_map(|it| it.parse::<u32>().ok());
    let is_new = (numbers.next(), numbers.next()) >= (Some(2), Some(54));
    if !is_new {
        let _ = writeln!(
            std::io::stderr(),
            "skipped: the control of {test}: no hooks in the settings of {}",
            version.trim()
        );
    }
    is_new
}

#[tokio::test]
async fn hooks_of_the_settings_do_not_run() {
    const EVENTS: [&str; 3] = [
        "post-checkout",
        "reference-transaction",
        "post-index-change",
    ];
    let repo = Repo::new();
    for event in EVENTS {
        // Git takes no name of an event for the name of a hook.
        repo.config(&format!("hook.mark-{event}.event"), event);
        let command = format!("{}; true", repo.touch(event));
        repo.config(&format!("hook.mark-{event}.command"), &command);
    }
    repo.use_copies().await;
    for event in EVENTS {
        assert!(!repo.mark(event).exists(), "{event}");
    }
    if knows_hooks("hooks_of_the_settings_do_not_run") {
        repo.add_control(&[]);
        for event in EVENTS {
            assert!(repo.mark(event).exists(), "{event}");
        }
    }
}

#[tokio::test]
async fn a_new_filter_does_not_prevent_removal_of_our_locked_copy() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let other = repo.create().await;
    let path = other.root().to_str().unwrap();
    git(&repo.root, &["worktree", "unlock", path]);
    git(&repo.root, &["worktree", "lock", "--reason", "keep", path]);
    fs::write(other.root().join("mine"), "keep").unwrap();
    fs::write(repo.root.join(".gitattributes"), "other filter=mark\n").unwrap();
    fs::write(repo.root.join("other"), "changed\n").unwrap();
    repo.config("filter.mark.clean", &format!("{}; cat", repo.touch("ran")));

    assert!(remove(&other, &repo.token).await.is_err());
    let pointer = wt.root().join(".git");
    let original = fs::read(&pointer).unwrap();
    fs::copy(other.root().join(".git"), &pointer).unwrap();
    assert!(remove(&wt, &repo.token).await.is_err());
    assert!(wt.root().join("other").exists());
    fs::write(pointer, original).unwrap();
    remove(&wt, &repo.token).await.unwrap();
    assert!(!wt.root().exists());
    assert_eq!(fs::read(other.root().join("mine")).unwrap(), b"keep");
    let list = git(&repo.root, &["worktree", "list", "--porcelain"]);
    let list = String::from_utf8(list).unwrap();
    assert!(
        !list.contains(wt.id()) && list.contains(other.id()),
        "{list}"
    );
    assert!(!repo.mark("ran").exists());
    git(&repo.root, &["diff"]);
    assert!(repo.mark("ran").exists());
}

#[tokio::test]
async fn removal_resumes_from_the_saved_record_without_a_git_file() {
    for filter in [true, false] {
        let repo = Repo::new();
        let wt = repo.create().await;
        fs::remove_file(wt.root().join(".git")).unwrap();
        if filter {
            repo.config("filter.mark.clean", "cat");
        }
        assert!(remove(&wt, &repo.token).await.is_err());
        assert!(wt.root().join("other").exists());
        fs::write(wt.root().with_extension("ready"), "").unwrap();
        remove(&wt, &repo.token).await.unwrap();
        assert!(!wt.root().exists());
        assert!(!repo.root.join(".git/worktrees").join(wt.id()).exists());
    }
}

/// Without a registration the saved record permits the removal, but not of a copy that leads to
/// another registration.
#[tokio::test]
async fn a_copy_without_a_registration_goes_only_by_the_saved_record() {
    for filter in [true, false] {
        let repo = Repo::new();
        let (wt, other) = (repo.create().await, repo.create().await);
        fs::remove_dir_all(repo.root.join(".git/worktrees").join(wt.id())).unwrap();
        if filter {
            repo.config("filter.mark.clean", "cat");
        }
        assert!(remove(&wt, &repo.token).await.is_err());
        fs::write(wt.root().with_extension("ready"), "").unwrap();
        let pointer = wt.root().join(".git");
        let own = fs::read(&pointer).unwrap();
        fs::copy(other.root().join(".git"), &pointer).unwrap();
        assert!(remove(&wt, &repo.token).await.is_err());
        assert!(wt.root().join("other").exists());
        fs::write(&pointer, own).unwrap();
        remove(&wt, &repo.token).await.unwrap();
        assert!(!wt.root().exists());
        assert!(other.root().join("other").exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn removal_leaves_link_targets_and_refuses_a_link_in_place_of_the_copy() {
    use std::os::unix::fs::symlink;

    let repo = Repo::new();
    let wt = repo.create().await;
    let outside = repo.mark("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), "mine").unwrap();
    symlink(&outside, wt.root().join("dir-link")).unwrap();
    symlink(outside.join("keep"), wt.root().join("file-link")).unwrap();
    repo.config("filter.mark.clean", "cat");
    let moved = repo.mark("moved");
    fs::rename(wt.root(), &moved).unwrap();
    symlink(&moved, wt.root()).unwrap();
    assert!(remove(&wt, &repo.token).await.is_err());
    assert!(wt.root().is_symlink());
    fs::remove_file(wt.root()).unwrap();
    fs::rename(moved, wt.root()).unwrap();
    remove(&wt, &repo.token).await.unwrap();
    assert!(!wt.root().exists());
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"mine");
}

#[tokio::test]
async fn a_repository_with_a_filter_has_no_copies() {
    let repo = Repo::new();
    fs::write(repo.root.join(".gitattributes"), "other filter=mark\n").unwrap();
    fs::write(repo.root.join("other"), "mine, longer\n").unwrap();
    let clean = format!("{}; cat", repo.touch("clean"));
    repo.config("filter.mark.clean", &clean);
    let made = create(&repo.root, &repo.parent, &repo.token).await;
    assert!(is_filter(made.map(|_| ()), "filter.mark"));
    assert!(is_filter(repo.make_named(&repo.root).await, "filter.mark"));
    let applied = apply(&repo.root, b"", &repo.token).await;
    assert!(is_filter(applied, "filter.mark"));
    assert!(repo.has_no_copies() && !repo.mark("clean").exists());
    git(&repo.root, &["diff"]);
    assert!(repo.mark("clean").exists());
}

/// Whatever the file is, and also when it holds only for a copy or is not there. The input of Git is
/// a file of its own for each command.
#[tokio::test]
async fn a_repository_that_includes_a_file_in_it_has_no_copies() {
    const OF_COPIES: &str = "includeIf.gitdir:worktrees/*.path";
    let repo = Repo::new();
    fs::write(repo.root.join(".gitattributes"), "other filter=mark\n").unwrap();
    git(&repo.root, &["add", "."]);
    git(&repo.root, &["commit", "-qm", "attributes"]);
    let program = format!("{}; cat", repo.touch("ran"));
    let filter = format!("[filter \"mark\"]\n\tclean = \"{program}\"\n\tsmudge = \"{program}\"\n");
    fs::write(repo.root.join(".git/copies"), filter).unwrap();
    let before = repo.snapshot();
    for (key, file) in [
        ("include.path", "copies"),
        ("include.path", "../later"),
        ("include.path", "/dev/stdin"),
        (OF_COPIES, "copies"),
    ] {
        // There it is an ordinary path that nothing is at.
        if cfg!(windows) && file == "/dev/stdin" {
            continue;
        }
        repo.config(key, file);
        let made = create(&repo.root, &repo.parent, &repo.token).await;
        let named = repo.make_named(&repo.root).await;
        let applied = apply(&repo.root, b"", &repo.token).await;
        for result in [made.map(|_| ()), named, applied] {
            assert!(is_include(&result, file), "{key} {file}: {result:?}");
        }
        git(&repo.root, &["config", "--unset", key]);
    }
    assert!(repo.has_no_copies() && !repo.mark("ran").exists());
    assert_eq!(repo.snapshot(), before);
    repo.config(OF_COPIES, "copies");
    repo.add_control(&[]);
    assert!(repo.mark("ran").exists());
}

/// The patch of an agent that changes `other`, with the attribute for the filter "mark" and the
/// file `later`.
async fn patch_with_attributes(repo: &Repo, later: &str) -> Vec<u8> {
    let wt = repo.create().await;
    for (name, text) in [
        ("other", "agent\n"),
        (".gitattributes", "other filter=mark\n"),
        ("later", later),
    ] {
        fs::write(wt.root().join(name), text).unwrap();
    }
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    patch.bytes
}

#[tokio::test]
async fn a_patch_brings_no_settings() {
    let repo = Repo::new();
    let clean = format!("{}; cat", repo.touch("clean"));
    let filter = format!("[filter \"mark\"]\n\tclean = \"{clean}\"\n");
    let patch = patch_with_attributes(&repo, &filter).await;
    repo.config("include.path", "../later");
    let applied = apply(&repo.root, &patch, &repo.token).await;
    assert!(is_include(&applied, "../later"), "{applied:?}");
    assert!(!repo.root.join("later").exists() && !repo.mark("clean").exists());
    // The same steps with a plain Git.
    let file = repo.mark("patch");
    fs::write(&file, &patch).unwrap();
    let file = file.to_str().unwrap();
    git(&repo.root, &["apply", file]);
    git(&repo.root, &["apply", "--check", "--reverse", file]);
    assert!(repo.mark("clean").exists());
}

/// The settings are looked at again before the files of an applied patch are compared with it.
#[tokio::test]
async fn an_applied_patch_is_not_compared_under_new_settings() {
    let repo = Repo::new();
    let patch = patch_with_attributes(&repo, "text\n").await;
    apply(&repo.root, &patch, &repo.token).await.unwrap();
    let program = program(&repo.root, &Closed::default()).unwrap();
    let verified = verify(&program, &repo.root, &repo.root, &patch, &repo.token).await;
    verified.unwrap();
    let clean = format!("{}; cat", repo.touch("clean"));
    repo.config("filter.mark.clean", &clean);
    let verified = verify(&program, &repo.root, &repo.root, &patch, &repo.token).await;
    let Err(Error::Unverified(why)) = verified else {
        panic!("{verified:?}");
    };
    assert!(is_filter(Err(*why), "filter.mark"));
    assert!(!repo.mark("clean").exists());
    git(&repo.root, &["diff"]);
    assert!(repo.mark("clean").exists());
}

/// A name is a path for Git and nothing else, here one that reads like a setting. The include is
/// made after the check, which refuses it.
#[cfg(unix)]
#[tokio::test]
async fn names_of_the_repository_are_no_settings() {
    use super::super::{copy_index, git::Git, submodules::pass_by};
    const NAME: &str = "[hook \"mark\"]\nevent = post-index-change\ncommand = touch ran\n#";
    let repo = Repo::new();
    let inner = repo.root.join(NAME);
    fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    let user = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
    let commit = ["commit", "-q", "--allow-empty", "-m", "inner"];
    git(&inner, &[&user[..], &commit].concat());
    git(&repo.root, &["add", "."]);
    let program = program(&repo.root, &Closed::default()).unwrap();
    let mut opened = Git::open(&program, &repo.root, &repo.token).await.unwrap();
    let _index = copy_index(&mut opened).await.unwrap();
    pass_by(&opened).await.unwrap();
    let index = opened.run(&["ls-files", "-v", "-z"]).await.unwrap();
    assert!(index.starts_with(b"h [hook") || contains(&index, b"\0h [hook"));
    repo.config("include.path", "/dev/stdin");
    let refused = pass_by(&opened).await;
    assert!(
        matches!(&refused, Err(Error::Git(why)) if why.contains("bad config")),
        "{refused:?}"
    );
    assert!(!repo.root.join("ran").exists());
}

#[cfg(unix)]
fn contains(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|it| it == part)
}

/// Git starts itself for some steps. Only on Windows it can take variables out for that.
#[tokio::test]
async fn what_git_starts_keeps_the_settings_of_a_copy() {
    let repo = Repo::new();
    let fsmonitor = format!("{}; false", repo.touch("fsmonitor"));
    repo.config("core.fsmonitor", &fsmonitor);
    repo.config("core.unsetenvvars", UNSET);
    repo.use_copies().await;
    assert!(!repo.mark("fsmonitor").exists());
    // `git worktree remove` starts `git status`.
    let off = ["-c", "core.fsmonitor=false"];
    let path = repo.add_control(&off);
    let remove = ["worktree", "remove", path.to_str().unwrap()];
    git(&repo.root, &[off.as_slice(), &remove].concat());
    assert_eq!(repo.mark("fsmonitor").exists(), cfg!(windows));
}

/// Git keeps the `-c` settings in one variable, and Windows limits its length.
#[tokio::test]
async fn long_values_of_the_repository_leave_room_for_the_settings_of_a_copy() {
    let repo = Repo::new();
    let hook = repo.root.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, format!("#!/bin/sh\n{}\n", repo.touch("hook"))).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let long = format!("\texcludesFile = {}\n", "'".repeat(200)).repeat(45);
    let short = "\texcludesFile = none\n".repeat(60);
    let fsmonitor = format!("\tfsmonitor = \"{}; false\"\n", repo.touch("fsmonitor"));
    repo.add_settings(&format!("[core]\n{long}{short}{fsmonitor}"));
    repo.use_copies().await;
    assert!(!repo.mark("hook").exists() && !repo.mark("fsmonitor").exists());
    git(&repo.root, &["status"]);
    assert!(repo.mark("fsmonitor").exists());
}

#[tokio::test]
async fn nothing_is_started_to_get_missing_objects() {
    let repo = Repo::new();
    let clone = partial_clone(&repo);
    let ssh = format!("{}; false", repo.touch("ssh"));
    for (key, value) in [
        ("remote.origin.url", "ssh://example.invalid/source"),
        ("core.sshCommand", ssh.as_str()),
        ("core.unsetenvvars", UNSET),
    ] {
        git(&clone, &["config", key, value]);
    }
    let made = repo.make_named(&clone).await;
    assert!(matches!(made, Err(Error::MissingObjects)), "{made:?}");
    assert!(repo.has_no_copies() && !repo.mark("ssh").exists());
    // The control fails too, but after it has started the program.
    let control = repo.parent.join("control");
    let out = Command::new("git")
        .args(["worktree", "add", "--detach", control.to_str().unwrap()])
        .current_dir(&clone)
        .output()
        .unwrap();
    assert!(!out.status.success() && repo.mark("ssh").exists());
}

/// Only microsoft/git would start the program; no Git of the tests does.
#[tokio::test]
async fn a_repository_with_virtual_files_has_no_copies() {
    let repo = Repo::new();
    repo.config("core.virtualfilesystem", &repo.touch("files"));
    let made = create(&repo.root, &repo.parent, &repo.token).await;
    let named = repo.make_named(&repo.root).await;
    for made in [made.map(|_| ()), named] {
        let refused = matches!(made, Err(Error::Settings(SettingsError::VirtualFiles)));
        assert!(refused, "{made:?}");
    }
    assert!(repo.has_no_copies());
}
