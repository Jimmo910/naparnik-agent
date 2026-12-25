#![cfg(test)]
//! The programs that the settings of a repository name do not run while a copy is made, looked at
//! and removed. Here they only create a file in the directory of the test ([`Repo::mark`]); Git for
//! Windows has the shell for them.
use std::future::pending;
use std::io::Write as _;

use super::super::Result;
use super::super::named::find;
use super::named::partial_clone;
use super::{Command, Error, Path, PathBuf, Repo, apply, create, finish, fs, git, remove};
use crate::git_settings::SettingsError;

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
        fs::read_dir(&self.parent).unwrap().next().is_none()
    }
}

fn is_filter(result: Result<()>, name: &str) -> bool {
    matches!(result, Err(Error::Settings(SettingsError::Filter(found))) if found == name)
}

/// Hooks of the settings are known to git 2.54 and later.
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
    repo.add_control(&[]);
    for event in EVENTS {
        if !repo.mark(event).exists() {
            let _ = writeln!(
                std::io::stderr(),
                "not proven: this git runs no {event} hook of the settings"
            );
        }
    }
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

/// The settings are looked at in the copy too, before its files are written.
#[tokio::test]
async fn a_filter_of_the_copy_alone_does_not_run() {
    let repo = Repo::new();
    fs::write(repo.root.join(".gitattributes"), "other filter=mark\n").unwrap();
    git(&repo.root, &["add", "."]);
    git(&repo.root, &["commit", "-qm", "attributes"]);
    let smudge = format!("{}; cat", repo.touch("smudge"));
    let filter = format!("[filter \"mark\"]\n\tsmudge = \"{smudge}\"\n");
    fs::write(repo.root.join(".git/copies"), filter).unwrap();
    repo.config("includeIf.gitdir:worktrees/*.path", "copies");
    let before = repo.snapshot();
    let made = create(&repo.root, &repo.parent, &repo.token).await;
    assert!(is_filter(made.map(|_| ()), "filter.mark"));
    assert!(is_filter(repo.make_named(&repo.root).await, "filter.mark"));
    assert!(repo.has_no_copies() && !repo.mark("smudge").exists());
    assert_eq!(repo.snapshot(), before);
    repo.add_control(&[]);
    assert!(repo.mark("smudge").exists());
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
