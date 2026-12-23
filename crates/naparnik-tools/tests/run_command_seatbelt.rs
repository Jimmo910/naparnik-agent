//! `run_command` under the real Seatbelt backend (macOS): the whole tool path (sandbox prepare,
//! spawn, timeout, process tree, denial hint). Elsewhere, or when the probe fails, every test
//! prints a visible "skipped: no seatbelt" line to stderr and returns.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_core::config::{Dirs, SandboxMode, SandboxSettings};
use naparnik_core::sandbox::seatbelt::SeatbeltBackend;
use naparnik_core::sandbox::{
    Availability, CommandSandbox, PolicyInputs, SandboxBackend, SandboxPolicy,
};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome};
use naparnik_tools::RunCommand;
use naparnik_tools::command::SystemProbeRunner;
use serde_json::json;

const SECRET: &str = "TOPSECRET-4711";

fn available(test: &str) -> bool {
    match SeatbeltBackend::default().probe(&SystemProbeRunner) {
        Availability::Available => true,
        Availability::Unavailable(why) => {
            require_sandbox(test, &why);
            let _ = writeln!(std::io::stderr(), "skipped: no seatbelt ({test}: {why})");
            false
        }
    }
}

/// With `NAPARNIK_REQUIRE_SANDBOX_TESTS=1` (set by check runs where the sandbox of this OS
/// must be available: macOS) a test that would skip fails instead.
fn require_sandbox(test: &str, why: &str) {
    let required = std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_some_and(|v| v == "1");
    assert!(
        !(cfg!(target_os = "macos") && required),
        "{test}: the sandbox is required (NAPARNIK_REQUIRE_SANDBOX_TESTS=1) but unavailable: \
         {why}"
    );
}

/// A canonical temp base with `home/` and `proj/`; the context runs in `proj/` with the
/// Seatbelt sandbox in `required` mode.
fn sandboxed_ctx(base: &Path) -> ToolContext {
    let project = base.join("proj");
    let temp = base.join("tmp");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&temp).unwrap();
    let home = base.join("home");
    let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
    let policy = SandboxPolicy::build(PolicyInputs {
        project_root: &project,
        home: Some(&home),
        dirs: &dirs,
        protected_files: &[],
        temp_dir: &temp,
        settings: &SandboxSettings::default(),
    });
    let mut ctx = ToolContext::new(project.clone(), project);
    ctx.sandbox = Arc::new(CommandSandbox::new(
        SandboxMode::Required,
        policy,
        Arc::new(SeatbeltBackend::default()),
        &SystemProbeRunner,
    ));
    assert!(ctx.sandbox.is_active());
    ctx
}

fn base() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    (tmp, base)
}

#[tokio::test]
async fn run_command_cannot_read_the_project_env() {
    if !available("run_command_cannot_read_the_project_env") {
        return;
    }
    let (_tmp, base) = base();
    let ctx = sandboxed_ctx(&base);
    std::fs::write(base.join("proj/.env"), SECRET).unwrap();
    let out = RunCommand
        .run(json!({"command": "cat .env; echo after"}), &ctx)
        .await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(!out.text.contains(SECRET), "{}", out.text);
    assert!(out.text.contains("Operation not permitted"), "{}", out.text);
    assert!(out.text.contains("after"), "{}", out.text);
    // A failed command whose output looks like a denial gets the hint line.
    let out = RunCommand.run(json!({"command": "cat .env"}), &ctx).await;
    assert!(out.text.starts_with("exit code: 1\n"), "{}", out.text);
    assert!(out.text.contains("[sandbox]"), "{}", out.text);
    assert!(!out.text.contains(SECRET), "{}", out.text);
    // An ordinary command in the same sandbox works.
    let out = RunCommand
        .run(json!({"command": "echo hi > f.txt && cat f.txt"}), &ctx)
        .await;
    assert_eq!(out.text, "exit code: 0\nhi\n");
}

/// Go gets a build cache a command can write to; the next command finds it, and it goes with
/// the session.
#[tokio::test]
async fn go_has_a_cache_of_the_session() {
    if !available("go_has_a_cache_of_the_session") {
        return;
    }
    if std::env::var_os("GOCACHE").is_some() {
        let _ = writeln!(std::io::stderr(), "skipped: GOCACHE is set here");
        return;
    }
    let (_tmp, base) = base();
    let ctx = sandboxed_ctx(&base);
    let fill = "mkdir -p \"$GOCACHE\" && echo built > \"$GOCACHE/a\" && echo \"$GOCACHE\"";
    let out = RunCommand.run(json!({"command": fill}), &ctx).await;
    let cache = out.text.strip_prefix("exit code: 0\n").unwrap();
    let cache = PathBuf::from(cache.trim_end());
    assert!(cache.starts_with(base.join("tmp")), "{}", cache.display());
    assert!(cache.join("a").is_file());
    let read = json!({"command": "cat \"$GOCACHE/a\""});
    let out = RunCommand.run(read, &ctx).await;
    assert_eq!(out.text, "exit code: 0\nbuilt\n");
    ctx.sandbox.close();
    assert_eq!(std::fs::read_dir(base.join("tmp")).unwrap().count(), 0);
}

fn process_gone(pid: u32) -> bool {
    let alive = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    if !alive {
        return true;
    }
    let ps = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&ps.stdout)
        .trim_start()
        .starts_with('Z')
}

/// The wrapper (`sandbox-exec`) execs the command in place, so the process group and the
/// tree kill on timeout work as without it.
#[tokio::test]
async fn timeout_kills_the_whole_tree_under_the_wrapper() {
    if !available("timeout_kills_the_whole_tree_under_the_wrapper") {
        return;
    }
    let (_tmp, base) = base();
    let ctx = sandboxed_ctx(&base);
    let pidfile = base.join("proj/pid");
    let command = "sleep 30 & echo $! > pid; echo started; wait";
    let start = Instant::now();
    let out = RunCommand
        .run(json!({"command": command, "timeout_sec": 1}), &ctx)
        .await;
    assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
    assert!(out.text.ends_with("\nstarted\n"), "{}", out.text);
    assert!(start.elapsed() < Duration::from_secs(4));
    let pid: u32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let start = Instant::now();
    while !process_gone(pid) {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "grandchild {pid} survived"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
