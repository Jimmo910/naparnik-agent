//! `/diff` with a real git: a partial clone is not completed from its remote, and the hooks of the
//! repository's settings do not run. The programs the settings name only create a marker file in
//! the test's own temp directory (`MARK`).
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, SystemTime};

use naparnik_core::sandbox::CommandSandbox;

use super::tests::git;
use super::{Show, diff_command, diff_text, output_within, resolve_git};
use crate::text;

struct Repo {
    tmp: tempfile::TempDir,
    project: PathBuf,
    git: PathBuf,
}

impl Repo {
    /// `project` in `tmp`, which must exist by now.
    fn new(tmp: tempfile::TempDir) -> Self {
        let project = tmp.path().join("project").canonicalize().unwrap();
        let path = std::env::var_os("PATH");
        let git = resolve_git(path.as_deref(), &project, &project, &[]).unwrap();
        Self { tmp, project, git }
    }

    fn mark(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// What `/diff` runs for `show`, within a time limit.
    async fn diff(&self, show: Show, mark: &Path) -> Output {
        let off = CommandSandbox::off();
        let mut cmd = diff_command(&self.git, &self.project, &off, show)
            .await
            .unwrap();
        cmd.env("MARK", mark);
        finished(cmd).await
    }

    /// `git <options> diff` without anything else `/diff` passes.
    async fn bare_diff(&self, options: &[&str], env: &[(&str, &str)], mark: &Path) -> Output {
        let mut cmd = tokio::process::Command::new(&self.git);
        cmd.args(options)
            .arg("diff")
            .current_dir(&self.project)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("MARK", mark)
            .envs(env.iter().copied());
        finished(cmd).await
    }
}

async fn finished(cmd: tokio::process::Command) -> Output {
    output_within(cmd, Duration::from_secs(60))
        .await
        .expect("git did not finish")
        .unwrap()
}

/// A partial clone with two changed files: git has the old text of `a.txt` and not that of
/// `b.txt`. Its settings name a program for the connection to the remote.
fn partial_clone() -> Repo {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q"]);
    git(&source, &["config", "uploadpack.allowFilter", "true"]);
    git(
        &source,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    fs::write(source.join("a.txt"), "first\n").unwrap();
    fs::write(source.join("b.txt"), "second\n").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-qm", "first"]);
    let clone = ["clone", "-q", "--no-checkout", "--no-local"];
    let from_to = ["--filter=blob:none", "source", "project"];
    git(tmp.path(), &[clone.as_slice(), &from_to].concat());
    let r = Repo::new(tmp);
    // Git fetches this one now, while the remote is the local directory.
    git(&r.project, &["cat-file", "blob", "HEAD:a.txt"]);
    git(&r.project, &["read-tree", "HEAD"]);
    let config = |key: &str, value: &str| git(&r.project, &["config", key, value]);
    config("remote.origin.url", "ssh://example.invalid/source");
    config("core.sshCommand", "touch \"$MARK\"; false");
    fs::write(r.project.join("a.txt"), "first\nadded to a\n").unwrap();
    fs::write(r.project.join("b.txt"), "second\nadded to b\n").unwrap();
    r
}

/// `/diff` reports a missing old text and starts no program to fetch it; a change whose old text
/// is there shows when no other is missing.
#[tokio::test]
async fn missing_objects_of_a_partial_clone_are_not_fetched() {
    let r = partial_clone();
    for (show, name) in [(Show::Patch, "patch"), (Show::Stat, "stat")] {
        let mark = r.mark(name);
        let out = r.diff(show, &mark).await;
        let shown = diff_text(&out);
        assert!(!mark.exists(), "{name}: {shown}");
        assert!(!out.status.success(), "{name}: {shown}");
        assert!(shown.contains(text::REPL_DIFF_FAILED), "{name}: {shown}");
    }
    // Git looks for all the old texts before the first file: with the one it has the change shows.
    git(&r.project, &["update-index", "--assume-unchanged", "b.txt"]);
    let mark = r.mark("present");
    let out = r.diff(Show::Patch, &mark).await;
    let shown = diff_text(&out);
    assert!(out.status.success() && !mark.exists(), "{shown}");
    assert!(shown.contains("+added to a"), "{shown}");
    git(
        &r.project,
        &["update-index", "--no-assume-unchanged", "b.txt"],
    );
    // Each of the two that a git before 2.45 knows is enough alone.
    let refused_fetch = ["-c", "fetch.parallel=-1"];
    let no_protocol = [("GIT_ALLOW_PROTOCOL", "none")];
    let mark = r.mark("alone");
    for out in [
        r.bare_diff(&refused_fetch, &[], &mark).await,
        r.bare_diff(&[], &no_protocol, &mark).await,
    ] {
        let shown = diff_text(&out);
        assert!(!out.status.success() && !mark.exists(), "{shown}");
    }
    // The program does start when git is not told otherwise.
    let mark = r.mark("control");
    let out = r.bare_diff(&[], &[], &mark).await;
    assert!(mark.exists(), "{}", diff_text(&out));
}

/// Filter drivers and hooks of the repository are switched off by name, those of the user are
/// kept; a key without a name is not one.
#[test]
fn hooks_and_filters_of_the_repository_are_switched_off_by_name() {
    use std::os::unix::process::ExitStatusExt;
    let listed = |stdout: &str| Output {
        status: std::process::ExitStatus::from_raw(0),
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    };
    let lines = "global\thook.own.command\nlocal\thook.jobs\nlocal\thook.a.b.command\n\
        worktree\thook.a.b.event\nlocal\tfilter.f.clean\n";
    let options = super::parse_overrides(&listed(lines)).unwrap();
    let settings: Vec<&str> = options.iter().map(String::as_str).collect();
    assert_eq!(
        settings,
        [
            "-c",
            "hook.a.b.enabled=false",
            "-c",
            "filter.f.clean=",
            "-c",
            "filter.f.smudge=",
            "-c",
            "filter.f.process=",
            "-c",
            "filter.f.required=false",
        ]
    );
    let err = super::parse_overrides(&listed("local\thook.a=b.command\n")).unwrap_err();
    assert_eq!(err, format!("{} hook.a=b", text::REPL_DIFF_BAD_NAME));
}

/// A hook of the repository's settings (git 2.54 and later) is not a file, so `core.hooksPath`
/// does not switch it off. `git diff` may write the index, and that has a hook.
#[tokio::test]
async fn a_hook_of_the_repository_settings_does_not_run() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    fs::create_dir(&project).unwrap();
    git(&project, &["init", "-q"]);
    let file = project.join("a.txt");
    fs::write(&file, "first\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "first"]);
    let r = Repo::new(tmp);
    let config = |key: &str, value: &str| git(&r.project, &["config", key, value]);
    config("hook.mark.event", "post-index-change");
    config("hook.mark.command", "touch \"$MARK\"; true");
    // The same text with another time: git then refreshes the index.
    let touch = |hours: u64| {
        let time = SystemTime::now() - Duration::from_secs(hours * 3600);
        let file = fs::File::options().write(true).open(&file).unwrap();
        file.set_modified(time).unwrap();
    };
    for (hours, show, name) in [(1, Show::Patch, "patch"), (2, Show::Stat, "stat")] {
        touch(hours);
        let mark = r.mark(name);
        let out = r.diff(show, &mark).await;
        let shown = diff_text(&out);
        assert!(out.status.success(), "{name}: {shown}");
        assert!(!mark.exists(), "{name}: {shown}");
    }
    touch(3);
    let mark = r.mark("control");
    let options = ["-c", "core.hooksPath=/dev/null"];
    let out = r.bare_diff(&options, &[], &mark).await;
    assert!(out.status.success(), "{}", diff_text(&out));
    if !mark.exists() {
        let _ = writeln!(
            std::io::stderr(),
            "not proven: this git runs no hooks of the settings"
        );
    }
}
