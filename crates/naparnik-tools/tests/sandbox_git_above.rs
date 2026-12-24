//! git under the real bwrap in a directory added to the project that lies inside another repository,
//! not at its root. Where bwrap does not work each test prints "skipped: no bwrap" and passes, or
//! fails where `NAPARNIK_REQUIRE_SANDBOX_TESTS=1` says the sandbox tests must run.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use naparnik_core::config::SandboxMode;
use naparnik_core::permissions::SECRET_NAMES;
use naparnik_core::sandbox::bwrap::BwrapBackend;
use naparnik_core::sandbox::{CommandSandbox, SandboxPolicy};
use naparnik_core::tool::{Tool, ToolContext};
use naparnik_tools::RunCommand;
use naparnik_tools::command::SystemProbeRunner;
use serde_json::json;

/// How the hint begins.
const ABOVE: &str = "[sandbox] A git repository lies above";
const ACROSS: &str = "GIT_DISCOVERY_ACROSS_FILESYSTEM=1";

/// `git <args>` of the user, outside the sandbox.
fn git(dir: &Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(done.success(), "git {args:?}");
}

struct Place {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    ctx: ToolContext,
}

impl Place {
    /// `base/main`, a project with a repository of its own, in a session with the sandbox, and
    /// `base/outer`, a repository of two committed files: `beside.txt` and `sub/project/in.txt`,
    /// the second one changed since. `None`: no bwrap here.
    fn new() -> Option<Self> {
        // Outside the host's `/tmp`: the sandbox has its own.
        let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let (main, outer) = (base.join("main"), base.join("outer"));
        for dir in [&main, &outer.join("sub/project"), &base.join("data")] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(main.join("own.txt"), "one\n").unwrap();
        fs::write(outer.join("beside.txt"), "beside\n").unwrap();
        fs::write(outer.join("sub/project/in.txt"), "one\n").unwrap();
        for repository in [&main, &outer] {
            git(repository, &["init", "-q"]);
            git(repository, &["add", "."]);
            git(repository, &["commit", "-q", "-m", "first"]);
        }
        fs::write(main.join("own.txt"), "two\n").unwrap();
        fs::write(outer.join("sub/project/in.txt"), "two\n").unwrap();
        let policy = SandboxPolicy {
            project_root: main.clone(),
            secret_names: SECRET_NAMES,
            read_deny: vec![base.join("data")],
            write_roots: vec![main.clone()],
            git_roots: vec![main.clone()],
            data_dir: base.join("data"),
            ..SandboxPolicy::default()
        };
        let backend = BwrapBackend::find(std::env::var_os("PATH").as_deref(), &[]);
        let sandbox = CommandSandbox::new(
            SandboxMode::Required,
            policy,
            Arc::new(backend),
            &SystemProbeRunner,
        );
        if !sandbox.is_active() {
            let why = sandbox.status_line();
            assert!(
                std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_none(),
                "{why}"
            );
            let _ = writeln!(std::io::stderr(), "skipped: no bwrap ({why})");
            return None;
        }
        let mut ctx = ToolContext::new(main.clone(), main);
        ctx.sandbox = Arc::new(sandbox);
        Some(Self {
            _tmp: tmp,
            base,
            ctx,
        })
    }

    /// `dir` is added to the project, as `/add-dir` does.
    fn add(&self, dir: &Path) {
        self.ctx.sandbox.add_root(dir, None).unwrap();
    }

    async fn run(&self, dir: &Path, command: &str) -> String {
        let args = json!({"command": command, "cwd": dir, "timeout_sec": 10});
        RunCommand.run(args, &self.ctx).await.text
    }
}

/// git does not find the repository, and the result says how to read it. Read so, it shows the
/// change of the directory alone; without a path the hidden files look deleted, as the hint warns.
#[tokio::test]
async fn a_repository_above_is_explained_and_can_be_read() {
    let Some(place) = Place::new() else { return };
    let project = place.base.join("outer/sub/project");
    place.add(&project);
    for command in ["git status", "git diff", "git log -1"] {
        let out = place.run(&project, command).await;
        assert!(!out.starts_with("exit code: 0"), "{command}: {out}");
        assert_eq!(out.matches(ABOVE).count(), 1, "{command}: {out}");
        for part in [ACROSS, "git status -- .", "unsandboxed: true"] {
            assert!(out.contains(part), "{command}, {part}: {out}");
        }
    }
    let out = place
        .run(&project, &format!("{ACROSS} git status --short -- ."))
        .await;
    assert_eq!(out, "exit code: 0\n M in.txt\n");
    let out = place
        .run(&project, &format!("{ACROSS} git diff --name-only -- ."))
        .await;
    assert_eq!(out, "exit code: 0\nsub/project/in.txt\n");
    let out = place
        .run(&project, &format!("{ACROSS} git log --format=%s -- ."))
        .await;
    assert_eq!(out, "exit code: 0\nfirst\n");
    let out = place
        .run(&project, &format!("{ACROSS} git status --short"))
        .await;
    assert!(out.contains(" D ../../beside.txt"), "{out}");
}

/// Writing the repository above stays impossible and gets the hint of every refused git write.
#[tokio::test]
async fn a_repository_above_is_not_written() {
    let Some(mut place) = Place::new() else {
        return;
    };
    let project = place.base.join("outer/sub/project");
    place.add(&project);
    let commit = "git -c user.name=T -c user.email=t@example.com commit -m x -- in.txt";
    let out = place.run(&project, &format!("{ACROSS} {commit}")).await;
    assert!(!out.starts_with("exit code: 0"), "{out}");
    assert!(out.contains("index.lock"), "{out}");
    assert!(
        out.contains("the whole .git directory is read-only"),
        "{out}"
    );
    assert!(!out.contains(ABOVE), "{out}");
    // Without the variable git does not get that far; nobody is asked when confirmations are off.
    let out = place.run(&project, commit).await;
    assert!(
        out.contains(ABOVE) && out.contains("The user decides"),
        "{out}"
    );
    place.ctx.unsandboxed_asks = false;
    let out = place.run(&project, commit).await;
    assert!(
        out.contains(ABOVE) && !out.contains("The user decides"),
        "{out}"
    );
}

/// The `.git` above is a file (a worktree): it is not shown, so the variable does not help, and the
/// hint does not promise it.
#[tokio::test]
async fn a_git_file_above_is_not_said_to_be_readable() {
    let Some(place) = Place::new() else { return };
    let tree = place.base.join("tree");
    let tree_arg = tree.to_str().unwrap();
    git(
        &place.base.join("outer"),
        &["worktree", "add", "-q", "--detach", tree_arg],
    );
    let project = tree.join("sub/project");
    place.add(&project);
    for command in ["git status".to_owned(), format!("{ACROSS} git status -- .")] {
        let out = place.run(&project, &command).await;
        assert!(out.starts_with("exit code: 128"), "{command}: {out}");
        assert!(out.contains(ABOVE), "{command}: {out}");
        assert!(out.contains("unsandboxed: true"), "{command}: {out}");
        assert!(!out.contains(ACROSS), "{command}: {out}");
    }
}

/// The same error of git where no repository lies above, and in a project with its own `.git`: no
/// hint. git works in that project as ever.
#[tokio::test]
async fn no_repository_above_no_hint() {
    let Some(place) = Place::new() else { return };
    // Not under the target directory: that one may lie in the clone of this project.
    let plain = tempfile::tempdir().unwrap();
    let plain = fs::canonicalize(plain.path()).unwrap();
    place.add(&plain);
    let out = place.run(&plain, "git status").await;
    assert!(out.starts_with("exit code: 128"), "{out}");
    assert!(out.contains("not a git repository"), "{out}");
    assert!(!out.contains(ABOVE), "{out}");

    let main = place.base.join("main");
    let out = place.run(&main, "git status --short").await;
    assert_eq!(out, "exit code: 0\n M own.txt\n");
    let out = place
        .run(&main, "echo 'fatal: not a git repository'; exit 128")
        .await;
    assert!(!out.contains(ABOVE), "{out}");
}
