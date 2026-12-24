//! `run_command` under the real bwrap backend (Linux, where its probe passes; otherwise each
//! test prints a visible "skipped: no bwrap" line and passes, or fails where
//! `NAPARNIK_REQUIRE_SANDBOX_TESTS=1` says the sandbox tests must run).
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_core::config::SandboxMode;
use naparnik_core::permissions::SECRET_NAMES;
use naparnik_core::sandbox::bwrap::BwrapBackend;
use naparnik_core::sandbox::{
    Availability, CommandSandbox, PROJECT_WRITE_DENY, SandboxBackend, SandboxPolicy,
};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome};
use naparnik_tools::command::SystemProbeRunner;
use naparnik_tools::{CommandOutput, RunCommand, SessionCommand};
use serde_json::json;

const SECRET: &str = "SECRET-VALUE-5519";

/// Set (to 1) where a skipped real sandbox test is a failure (CI).
const REQUIRE: &str = "NAPARNIK_REQUIRE_SANDBOX_TESTS";

/// The backend when it works here (the skip line goes straight to stderr, past the harness's
/// capture; under [`REQUIRE`] a skip fails).
fn backend() -> Option<BwrapBackend> {
    let backend = BwrapBackend::find(std::env::var_os("PATH").as_deref(), &[]);
    match backend.probe(&SystemProbeRunner) {
        Availability::Available => Some(backend),
        Availability::Unavailable(why) => {
            assert!(
                std::env::var_os(REQUIRE).is_none(),
                "{REQUIRE} is set and bwrap does not work here: {why}"
            );
            let _ = writeln!(std::io::stderr(), "skipped: no bwrap ({why})");
            None
        }
    }
}

/// A temp directory outside the host's `/tmp` (the sandbox has its own `/tmp`): cargo's temp
/// directory for integration tests, in the target directory.
fn test_dir() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// A project with a `.env` and a temp write root; a context whose sandbox is bwrap (`required`).
fn setup(backend: BwrapBackend) -> (tempfile::TempDir, PathBuf, ToolContext) {
    let tmp = test_dir();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(base.join("tmp")).unwrap();
    std::fs::create_dir_all(base.join("data")).unwrap();
    std::fs::write(project.join(".env"), SECRET).unwrap();
    let policy = SandboxPolicy {
        project_root: project.clone(),
        secret_names: SECRET_NAMES,
        read_deny: vec![base.join("data")],
        write_roots: vec![project.clone(), base.join("tmp")],
        data_dir: base.join("data"),
        write_deny: PROJECT_WRITE_DENY
            .iter()
            .map(|rel| project.join(rel))
            .collect(),
        ..SandboxPolicy::default()
    };
    let mut ctx = ToolContext::new(project.clone(), project.clone());
    ctx.sandbox = Arc::new(CommandSandbox::new(
        SandboxMode::Required,
        policy,
        Arc::new(backend),
        &SystemProbeRunner,
    ));
    assert!(ctx.sandbox.is_active(), "{}", ctx.sandbox.status_line());
    (tmp, project, ctx)
}

#[tokio::test]
async fn run_command_cannot_read_env_under_bwrap() {
    let Some(backend) = backend() else { return };
    let (_tmp, _project, ctx) = setup(backend);
    let out = RunCommand
        .run(json!({"command": "cat .env", "timeout_sec": 10}), &ctx)
        .await;
    // A failing command is an ordinary result with its exit code.
    assert!(out.text.contains("exit code: 1"), "{}", out.text);
    assert!(!out.text.contains(SECRET), "{}", out.text);
    assert!(out.text.contains("[sandbox]"), "no hint: {}", out.text);
    let out = RunCommand
        .run(
            json!({"command": "echo ok > made.txt && cat made.txt", "timeout_sec": 10}),
            &ctx,
        )
        .await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
}

/// A file beside the project is not there for a command, and the result says how to open it; about
/// a secret it says nothing.
#[tokio::test]
async fn a_hidden_file_is_explained_under_bwrap() {
    let Some(backend) = backend() else { return };
    let (tmp, _project, ctx) = setup(backend);
    let other = tmp.path().join("other");
    std::fs::create_dir(&other).unwrap();
    for (file, explained) in [("data.txt", true), (".env", false)] {
        std::fs::write(other.join(file), SECRET).unwrap();
        let command = format!("cat ../other/{file}");
        let out = RunCommand
            .run(json!({"command": command, "timeout_sec": 10}), &ctx)
            .await;
        assert!(!out.text.contains(SECRET), "{}", out.text);
        assert_eq!(out.text.contains("readable = ["), explained, "{}", out.text);
    }
}

/// Git's setting for plain paths arrives in the sandbox too.
#[tokio::test]
async fn git_prints_russian_paths_as_letters_under_bwrap() {
    let Some(backend) = backend() else { return };
    let (_tmp, project, ctx) = setup(backend);
    let made = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&project)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::create_dir(project.join("Документы")).unwrap();
    std::fs::write(project.join("Документы/Заказ.bsl"), "x").unwrap();
    let command = "GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null \
                   git status --porcelain -uall";
    let out = RunCommand
        .run(json!({"command": command, "timeout_sec": 10}), &ctx)
        .await;
    assert!(out.text.contains("?? Документы/Заказ.bsl"), "{}", out.text);
}

/// Go gets a build cache a command can write to; the next command finds it, it is not in the
/// home directory, and it goes with the session. Without the sandbox nothing is set.
#[tokio::test]
async fn go_has_a_cache_of_the_session_under_bwrap() {
    let Some(backend) = backend() else { return };
    if std::env::var_os("GOCACHE").is_some() {
        let _ = writeln!(std::io::stderr(), "skipped: GOCACHE is set here");
        return;
    }
    let (tmp, _project, mut ctx) = setup(backend);
    let sessions = tmp.path().join("data/sandbox-tmp");
    let count = || std::fs::read_dir(&sessions).unwrap().count();
    let fill = "mkdir -p \"$GOCACHE\" && echo built > \"$GOCACHE/a\" && echo \"$GOCACHE\"";
    let out = RunCommand
        .run(json!({"command": fill, "timeout_sec": 10}), &ctx)
        .await;
    assert_eq!(out.text, "exit code: 0\n/tmp/naparnik-go-build\n");
    let out = RunCommand
        .run(
            json!({"command": "cat \"$GOCACHE/a\"", "timeout_sec": 10}),
            &ctx,
        )
        .await;
    assert_eq!(out.text, "exit code: 0\nbuilt\n");
    assert_eq!(count(), 1);
    ctx.unsandboxed = true;
    let plain = json!({"command": "echo \"[$GOCACHE]\"", "unsandboxed": true, "reason": "r"});
    let out = RunCommand.run(plain, &ctx).await;
    assert_eq!(out.text, "exit code: 0\n[]\n");
    ctx.sandbox.close();
    assert_eq!(count(), 0);
}

/// A refused Unix socket gets the hint of every sandbox refusal.
#[tokio::test]
async fn a_refused_unix_socket_gets_the_hint_under_bwrap() {
    let Some(backend) = backend() else { return };
    let (_tmp, _project, ctx) = setup(backend);
    let script = "import socket; socket.socket(socket.AF_UNIX)";
    let command = format!("python3 -c '{script}'");
    let out = RunCommand
        .run(json!({"command": command, "timeout_sec": 10}), &ctx)
        .await;
    assert!(out.text.contains("Permission denied"), "{}", out.text);
    assert!(out.text.contains("Unix sockets too"), "{}", out.text);
    assert!(out.text.contains("unsandboxed: true"), "{}", out.text);
}

/// A background command is in the same sandbox, and the hint about it stands in its output.
#[tokio::test]
async fn a_background_command_cannot_read_env_under_bwrap() {
    let Some(backend) = backend() else { return };
    let (_tmp, _project, ctx) = setup(backend);
    let background = naparnik_core::background::Background::default();
    let args = json!({"command": "cat .env", "background": true});
    let started = SessionCommand::new(background.clone())
        .run(args, &ctx)
        .await;
    assert_eq!(started.status, ToolOutcome::Ok, "{}", started.text);
    background.get(1).unwrap().ended().await;
    let out = CommandOutput::new(background)
        .run(json!({"id": 1}), &ctx)
        .await;
    assert!(out.text.starts_with("exit code: 1\n"), "{}", out.text);
    assert!(!out.text.contains(SECRET), "{}", out.text);
    assert!(out.text.contains("[sandbox]"), "no hint: {}", out.text);
}

/// The timeout stops the whole tree under the wrapper: a background subshell that would write a
/// file two seconds later never does (bwrap's own session and PID namespace must not let it
/// escape the process-group kill).
/// The whole .git is read-only under bwrap; a refused write in it gets the hint that git
/// commands which write the repository need `unsandboxed: true`, worded by whether the user is
/// asked.
#[tokio::test]
async fn a_refused_git_write_gets_the_git_hint_under_bwrap() {
    let Some(backend) = backend() else { return };
    let (_tmp, project, mut ctx) = setup(backend);
    // The session's git rules cover the project (as `SandboxPolicy::build` sets them).
    let mut policy = SandboxPolicy::clone(&ctx.sandbox.policy());
    policy.git_roots = vec![project.clone()];
    ctx.sandbox = Arc::new(CommandSandbox::new(
        SandboxMode::Required,
        policy,
        Arc::new(self::backend().unwrap()),
        &SystemProbeRunner,
    ));
    let write = json!({"command": "touch .git/index.lock", "timeout_sec": 10});
    let out = RunCommand.run(write.clone(), &ctx).await;
    assert!(!project.join(".git/index.lock").exists());
    assert!(
        out.text
            .contains("on this system the whole .git directory is read-only inside the sandbox"),
        "{}",
        out.text
    );
    assert!(
        out.text.contains("git add, git commit, git checkout"),
        "{}",
        out.text
    );
    assert!(out.text.contains("unsandboxed: true"), "{}", out.text);
    assert!(out.text.contains("The user decides"), "{}", out.text);
    ctx.unsandboxed_asks = false;
    let out = RunCommand.run(write, &ctx).await;
    assert!(!out.text.contains("The user decides"), "{}", out.text);
    assert!(out.text.contains("ask rule"), "{}", out.text);
    // A refused write outside .git: the plain hint.
    let out = RunCommand
        .run(
            json!({"command": "touch ../outside", "timeout_sec": 10}),
            &ctx,
        )
        .await;
    assert!(
        out.text.contains("[sandbox] The command ran isolated:"),
        "{}",
        out.text
    );
    assert!(!out.text.contains("whole .git"), "{}", out.text);
    assert!(!project.join("../outside").exists());
}

#[tokio::test]
async fn a_timeout_kills_the_tree_under_bwrap() {
    let Some(backend) = backend() else { return };
    let (_tmp, project, ctx) = setup(backend);
    let start = Instant::now();
    let out = RunCommand
        .run(
            json!({"command": "(sleep 2; touch late) & echo started; wait", "timeout_sec": 1}),
            &ctx,
        )
        .await;
    assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
    assert!(out.text.contains("started"), "{}", out.text);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    assert!(
        !exists(&project, "late"),
        "the background subshell survived"
    );
}

fn exists(dir: &Path, name: &str) -> bool {
    dir.join(name).exists()
}

/// Set in the re-started test binary (a test cannot set its own variables: `set_var` is
/// `unsafe`).
const ENV_CHILD: &str = "NAPARNIK_BWRAP_ENV_TEST_CHILD";
const ENV_CHILD_OK: &str = "bwrap-env-child-ok";
/// A fake value of the program's key variable in the test process (never a real key).
const FAKE_KEY: &str = "fake-key-SB5-0042";
const ENV_VARS: &[(&str, &str)] = &[
    ("SSH_AUTH_SOCK", "/tmp/agent.sock"),
    ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1/bus"),
    ("WAYLAND_DISPLAY", "wayland-9"),
    ("DOCKER_HOST", "unix:///run/docker.sock"),
    ("NPM_TOKEN", "npm-hidden"),
    ("CI_JOB_TOKEN", "ci-hidden"),
    ("MY_API_KEY", "api-hidden"),
    ("AWS_PROFILE", "aws-hidden"),
    ("TMUX", "/tmp/tmux-1/default,1,0"),
    ("STY", "1.pts-0.host"),
    ("NVIM_LISTEN_ADDRESS", "/tmp/nvim.sock"),
    ("NAPARNIK_API_KEY", FAKE_KEY),
    ("PASSED_SECRET", "passed-value"),
    ("PLAIN_SETTING", "plain-value"),
];

/// Set in the test binary started again with [`MISSING`] as `LD_PRELOAD`.
const LOADER_CHILD: &str = "NAPARNIK_BWRAP_LOADER_TEST_CHILD";
/// A library that is not there: the loader of glibc complains about it once for each program that
/// starts with the variable, and goes on.
const MISSING: &str = "/nonexistent/naparnik-test.so";

/// The programs of the sandbox start without the variables of the loader: the one complaint comes
/// from the command inside, as many as without the sandbox, and the command sees the value.
#[tokio::test]
async fn the_variables_of_the_loader_reach_only_the_command_under_bwrap() {
    if std::env::var_os(LOADER_CHILD).is_none() {
        let name = "the_variables_of_the_loader_reach_only_the_command_under_bwrap";
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env(LOADER_CHILD, "1")
            .env("LD_PRELOAD", MISSING)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{text}");
        assert!(
            text.contains(ENV_CHILD_OK) || text.contains("skipped: no bwrap"),
            "the child did not run: {text}"
        );
        return;
    }
    let Some(backend) = backend() else { return };
    let (_tmp, _project, mut ctx) = setup(backend);
    // The backend as the program makes it, with the variables of this process.
    let policy = SandboxPolicy::clone(&ctx.sandbox.policy());
    let sandbox = naparnik_tools::command::command_sandbox(SandboxMode::Required, policy);
    ctx.sandbox = Arc::new(sandbox);
    assert!(ctx.sandbox.is_active(), "{}", ctx.sandbox.status_line());
    let args = json!({"command": "echo \"value=$LD_PRELOAD\"", "timeout_sec": 10});
    let inside = RunCommand.run(args, &ctx).await;
    ctx.unsandboxed = true;
    let args = json!({"command": "echo \"value=$LD_PRELOAD\"", "timeout_sec": 10,
                      "unsandboxed": true, "reason": "r"});
    let plain = RunCommand.run(args, &ctx).await;
    let complaints = |text: &str| text.matches("cannot be preloaded").count();
    if cfg!(target_env = "gnu") {
        assert_eq!(complaints(&plain.text), 1, "{}", plain.text);
    }
    let value = format!("value={MISSING}");
    for out in [&inside, &plain] {
        assert!(out.text.contains(&value), "{}", out.text);
    }
    assert_eq!(
        complaints(&inside.text),
        complaints(&plain.text),
        "{}",
        inside.text
    );
    println!("{ENV_CHILD_OK}");
}

/// Under the real bwrap: the hidden variables (and the program's key variable) are not in the
/// command's environment, the one named in `env_pass` and an ordinary one are; no process
/// the command can see (`/proc/*/environ`, `/proc/1` included) has the key of this process.
#[tokio::test]
async fn hidden_variables_do_not_reach_a_command_under_bwrap() {
    if std::env::var_os(ENV_CHILD).is_none() {
        let name = "hidden_variables_do_not_reach_a_command_under_bwrap";
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--test-threads=1"])
            .env(ENV_CHILD, "1")
            .envs(ENV_VARS.iter().copied())
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{text}");
        assert!(
            text.contains(ENV_CHILD_OK) || text.contains("skipped: no bwrap"),
            "the child did not run: {text}"
        );
        return;
    }
    let Some(backend) = backend() else { return };
    let tmp = test_dir();
    let project = std::fs::canonicalize(tmp.path()).unwrap();
    let data = test_dir();
    let policy = SandboxPolicy {
        project_root: project.clone(),
        write_roots: vec![project.clone()],
        data_dir: std::fs::canonicalize(data.path()).unwrap(),
        env_pass: vec!["PASSED_SECRET".to_owned()],
        ..SandboxPolicy::default()
    };
    let mut ctx = ToolContext::new(project.clone(), project.clone());
    ctx.sandbox = Arc::new(CommandSandbox::new(
        SandboxMode::Required,
        policy,
        Arc::new(backend),
        &SystemProbeRunner,
    ));
    assert!(ctx.sandbox.is_active(), "{}", ctx.sandbox.status_line());
    let names: Vec<&str> = ENV_VARS.iter().map(|(name, _)| *name).collect();
    let command = format!("env | grep -E '^({})='", names.join("|"));
    let out = RunCommand
        .run(json!({"command": command, "timeout_sec": 10}), &ctx)
        .await;
    assert!(out.text.contains("exit code: 0"), "{}", out.text);
    for (name, value) in ENV_VARS {
        let present = out.text.contains(&format!("{name}={value}"));
        let expected = matches!(*name, "PASSED_SECRET" | "PLAIN_SETTING");
        assert_eq!(present, expected, "{name}: {}", out.text);
    }
    // The command's PID namespace shows no process of the program: `/proc/1` is the
    // sandbox's own init, and no environment readable there holds the key of this process.
    let command = "echo \"pid1=$(tr '\\0' ' ' < /proc/1/cmdline)\"; \
                   for f in /proc/[0-9]*/environ; do tr '\\0' '\\n' < \"$f\"; done 2>/dev/null; \
                   echo procs=$(ls -d /proc/[0-9]* | wc -l)";
    let out = RunCommand
        .run(json!({"command": command, "timeout_sec": 10}), &ctx)
        .await;
    let pid1 = out
        .text
        .lines()
        .find(|l| l.starts_with("pid1="))
        .unwrap_or("");
    assert!(pid1.contains("bwrap"), "{}", out.text);
    assert!(
        out.text.contains("PLAIN_SETTING=plain-value"),
        "{}",
        out.text
    );
    assert!(!out.text.contains(FAKE_KEY), "{}", out.text);
    let own = format!("/proc/{}/environ", std::process::id());
    assert!(
        std::fs::read_to_string(&own).is_ok_and(|env| env.contains(FAKE_KEY)),
        "the test process itself has the key"
    );
    println!("{ENV_CHILD_OK}");
}
