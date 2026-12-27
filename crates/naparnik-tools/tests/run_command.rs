//! `run_command` against a real shell (Unix; Windows is only compiled).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolOutput, ToolRegistry};
use naparnik_tools::{RunCommand, register_command_tools};
use serde_json::{Value, json};

fn ctx(dir: &Path) -> ToolContext {
    ToolContext::new(dir.to_path_buf(), dir.to_path_buf())
}

async fn run(ctx: &ToolContext, args: Value) -> ToolOutput {
    RunCommand.run(args, ctx).await
}

/// `true` once the process is gone: `kill -0` finds no such process, or `ps` shows a zombie
/// waiting to be reaped. Portable (Linux and macOS), no `/proc`.
fn process_gone(pid: u32) -> bool {
    let alive = std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .expect("kill -0")
        .success();
    if !alive {
        return true;
    }
    let ps = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&ps.stdout)
        .trim_start()
        .starts_with('Z')
}

/// `process_gone` must see a live process (on macOS a missing `/proc` once made it always true)
/// and must count a zombie and a reaped process as gone.
#[test]
fn process_gone_tells_live_from_dead() {
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id();
    assert!(!process_gone(pid), "a live process counted as gone");
    child.kill().unwrap();
    // Not reaped yet: a zombie of ours.
    let start = Instant::now();
    while !process_gone(pid) {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "the zombie counted as alive"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait().unwrap();
    assert!(process_gone(pid));
}

fn wait_gone(pid: u32) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if process_gone(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Reads the PID a command wrote, waiting for the file to appear.
async fn read_pid(path: &Path) -> u32 {
    let start = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse()
        {
            return pid;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no pid file");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Starts a grandchild (`sleep 30`) that holds the output pipe, writes its PID, prints `started`
/// and waits.
fn tree_command(pidfile: &Path) -> String {
    format!(
        "sleep 30 & echo $! > '{}'; echo started; wait",
        pidfile.display()
    )
}

#[tokio::test]
async fn exit_codes_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let c = ctx(dir.path());
    let out = run(&c, json!({"command": "echo hi"})).await;
    assert_eq!(out, ToolOutput::ok("exit code: 0\nhi\n"));
    // A non-zero code is still `Ok`: the model reads the code.
    let out = run(&c, json!({"command": "echo fail; exit 3"})).await;
    assert_eq!(out, ToolOutput::ok("exit code: 3\nfail\n"));
    let out = run(&c, json!({"command": "true"})).await;
    assert_eq!(out, ToolOutput::ok("exit code: 0"));
}

#[tokio::test]
async fn stdout_and_stderr_are_merged_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &ctx(dir.path()),
        json!({"command": "echo a; echo b >&2; echo c; echo d >&2"}),
    )
    .await;
    assert_eq!(out.status, ToolOutcome::Ok);
    assert_eq!(out.text, "exit code: 0\na\nb\nc\nd\n");
}

#[tokio::test]
async fn stdin_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let out = run(
        &ctx(dir.path()),
        json!({"command": "cat; echo after", "timeout_sec": 10}),
    )
    .await;
    assert_eq!(out, ToolOutput::ok("exit code: 0\nafter\n"));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn timeout_kills_the_whole_tree() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let start = Instant::now();
    let out = run(
        &ctx(dir.path()),
        json!({"command": tree_command(&pidfile), "timeout_sec": 1}),
    )
    .await;
    let elapsed = start.elapsed();
    assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
    assert!(out.text.contains("in 1 s"), "{}", out.text);
    assert!(
        out.text.ends_with("\nstarted\n"),
        "partial output: {}",
        out.text
    );
    // SIGTERM is enough for `sh` and `sleep`: no need to wait for the SIGKILL grace.
    assert!(elapsed < Duration::from_secs(4), "{elapsed:?}");
    let grandchild = read_pid(&pidfile).await;
    assert!(wait_gone(grandchild), "grandchild {grandchild} survived");
}

#[tokio::test]
async fn a_term_handler_can_flush_a_large_report_before_cleanup() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let command = "trap 'dd if=/dev/zero bs=65536 count=128 2>/dev/null && \
                   echo flushed && touch cleaned; exit' TERM; while :; do sleep 0.1; done";
    let args = json!({"command": command, "timeout_sec": 1});
    let out = run(&ctx(dir.path()), args).await;
    assert_eq!(out.status, ToolOutcome::Timeout);
    assert!(dir.path().join("cleaned").is_file());
    assert!(out.text.ends_with("flushed\n"));
}

#[tokio::test]
async fn redirecting_output_does_not_shorten_the_term_grace_period() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let command = "exec >log 2>&1; trap 'sleep 0.5; touch cleaned; exit' TERM; \
                   while :; do sleep 0.1; done";
    let args = json!({"command": command, "timeout_sec": 1});
    let out = run(&ctx(dir.path()), args).await;
    assert_eq!(out.status, ToolOutcome::Timeout);
    assert!(dir.path().join("cleaned").is_file());
}

#[tokio::test]
async fn timeout_kills_a_tree_that_ignores_sigterm() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let command = format!(
        "trap '' TERM; sh -c \"trap '' TERM; echo \\$\\$ > '{}'; while :; do sleep 0.1; done\" & echo started; wait",
        pidfile.display()
    );
    let start = Instant::now();
    let out = run(
        &ctx(dir.path()),
        json!({"command": command, "timeout_sec": 1}),
    )
    .await;
    assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
    assert!(out.text.ends_with("\nstarted\n"), "{}", out.text);
    // 1 s timeout + 2 s SIGTERM grace, then SIGKILL.
    assert!(start.elapsed() >= Duration::from_secs(3));
    let grandchild = read_pid(&pidfile).await;
    assert!(wait_gone(grandchild), "grandchild {grandchild} survived");
}

#[tokio::test]
async fn cancellation_kills_the_whole_tree() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let c = ctx(dir.path());
    let cancel = c.cancel.clone();
    let command = tree_command(&pidfile);
    let task = tokio::spawn(async move {
        RunCommand
            .run(json!({"command": command, "timeout_sec": 60}), &c)
            .await
    });
    let grandchild = read_pid(&pidfile).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let start = Instant::now();
    cancel.cancel();
    let out = task.await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(4));
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    assert!(out.text.contains("interrupted"), "{}", out.text);
    assert!(out.text.ends_with("\nstarted\n"), "{}", out.text);
    assert!(wait_gone(grandchild), "grandchild {grandchild} survived");
}

#[tokio::test]
async fn background_process_holding_output_does_not_block() {
    let dir = tempfile::tempdir().unwrap();
    let pidfile = dir.path().join("pid");
    let start = Instant::now();
    let out = run(
        &ctx(dir.path()),
        json!({"command": format!("sleep 30 & echo $! > '{}'; echo done", pidfile.display()), "timeout_sec": 20}),
    )
    .await;
    assert_eq!(out, ToolOutput::ok("exit code: 0\ndone\n"));
    assert!(start.elapsed() < Duration::from_secs(5));
    let pid = read_pid(&pidfile).await;
    assert!(wait_gone(pid), "background {pid} survived");
}

fn parse_omitted(text: &str) -> usize {
    let prefix = "[… ";
    let start = text.find(prefix).expect("marker") + prefix.len();
    let rest = &text[start..];
    rest[..rest.find(' ').unwrap()].parse().unwrap()
}

#[tokio::test]
async fn output_is_capped_with_head_and_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = ctx(dir.path());
    c.limits.max_output_chars = 1000;
    let out = run(&c, json!({"command": "seq 1 100000"})).await;
    assert_eq!(out.status, ToolOutcome::Ok);
    let body = out.text.strip_prefix("exit code: 0\n").unwrap();
    assert!(body.starts_with("1\n2\n3\n"), "{body}");
    assert!(body.ends_with("99999\n100000\n"), "{body}");
    let omitted = parse_omitted(body);
    let marker = format!("\n[… {omitted} characters omitted …]\n");
    let kept = body.chars().count() - marker.chars().count();
    let total: usize = (1..=100_000u32).map(|i| i.to_string().len() + 1).sum();
    assert!(kept <= 1000, "{kept}");
    assert_eq!(kept + omitted, total);

    // Over the limit but small: the same cut through `truncate_middle`.
    let out = run(&c, json!({"command": "printf 'x%.0s' $(seq 1 3000)"})).await;
    let body = out.text.strip_prefix("exit code: 0\n").unwrap();
    assert_eq!(parse_omitted(body), 3000 - 1000 + 64);
}

#[tokio::test]
async fn cwd_argument_is_resolved_against_context_cwd() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/marker.txt"), "").unwrap();
    let c = ctx(dir.path());
    let out = run(&c, json!({"command": "ls", "cwd": "sub"})).await;
    assert_eq!(out, ToolOutput::ok("exit code: 0\nmarker.txt\n"));
    // Default: the context directory.
    let out = run(&c, json!({"command": "pwd -P"})).await;
    let real: PathBuf = dir.path().canonicalize().unwrap();
    assert_eq!(out.text, format!("exit code: 0\n{}\n", real.display()));

    let out = run(&c, json!({"command": "ls", "cwd": "missing"})).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(
        out.text.contains("does not exist or is not a directory"),
        "{}",
        out.text
    );
    assert!(out.text.contains("missing"), "{}", out.text);
}

#[tokio::test]
async fn output_is_decoded_lossily() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &ctx(dir.path()),
        json!({"command": "printf 'ok \\377 привет\\n'"}),
    )
    .await;
    assert_eq!(out, ToolOutput::ok("exit code: 0\nok \u{FFFD} привет\n"));
}

const FAKE_KEY: &str = "fake-key-4f1c9a";

/// Re-runs this test binary with the API key variables set for the child process only (the
/// test process environment is not touched) and lets [`api_key_probe`] check what a command sees.
#[test]
fn api_key_does_not_reach_commands() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "api_key_probe",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("NAPARNIK_API_KEY", FAKE_KEY)
        .env("NAPARNIK_API_KEY_FILE", "/fake/naparnik/api_key")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("probe: checked"),
        "the probe did not run: {stdout}"
    );
    assert!(stdout.contains("1 passed"), "{stdout}");
}

#[tokio::test]
#[ignore = "run by api_key_does_not_reach_commands with the key in its environment"]
async fn api_key_probe() {
    // The variable is really there, so an empty `printenv` below means the tool removed it.
    assert_eq!(std::env::var("NAPARNIK_API_KEY").as_deref(), Ok(FAKE_KEY));
    let dir = tempfile::tempdir().unwrap();
    let out = run(
        &ctx(dir.path()),
        json!({"command": "printenv NAPARNIK_API_KEY; printenv NAPARNIK_API_KEY_FILE; env | grep -c NAPARNIK_API_KEY; echo end"}),
    )
    .await;
    assert_eq!(out, ToolOutput::ok("exit code: 0\n0\nend\n"));
    println!("probe: checked");
}

#[test]
fn registration() {
    let mut registry = ToolRegistry::new();
    let outputs = Default::default();
    register_command_tools(&mut registry, &outputs).unwrap();
    assert_eq!(
        registry.names(),
        ["run_command", "update_plan", "command_output"]
    );
    assert!(register_command_tools(&mut registry, &outputs).is_err());
}

/// Runs `command` with an event channel and a call id; returns the result and the live pieces.
#[allow(clippy::panic)] // test helper: panicking fails the test
async fn run_live(dir: &Path, command: &str) -> (ToolOutput, Vec<String>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut c = ctx(dir).for_call("c1");
    c.events = Some(tx);
    let output = run(&c, json!({"command": command})).await;
    drop(c);
    let mut texts = Vec::new();
    while let Some(event) = rx.recv().await {
        match event {
            naparnik_core::protocol::Event::ToolOutputDelta { call_id, text } => {
                assert_eq!(call_id, "c1");
                texts.push(text);
            }
            other => panic!("unexpected event {other:?}"),
        }
    }
    (output, texts)
}

/// The output comes as `ToolOutputDelta`s while the command runs, in order; the
/// result for the model is the same as without a listener.
#[tokio::test]
async fn output_is_streamed_in_order_and_the_result_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let command = "printf 'один\\n'; sleep 0.3; printf 'два\\n'; sleep 0.3; printf 'три\\n'";
    let (live, texts) = run_live(dir.path(), command).await;
    assert!(texts.len() >= 3, "{texts:?}");
    assert_eq!(texts.concat(), "один\nдва\nтри\n");
    assert_eq!(texts[0], "один\n");

    let quiet = run(&ctx(dir.path()), json!({"command": command})).await;
    assert_eq!(live, quiet);
    assert_eq!(live.text, "exit code: 0\nодин\nдва\nтри\n");
}

/// A runaway command does not flood the channel: between two pieces only the tail is kept.
#[tokio::test]
async fn a_flood_of_output_is_thinned_to_its_tail() {
    let dir = tempfile::tempdir().unwrap();
    let (output, texts) =
        run_live(dir.path(), "yes 0123456789 | head -c 3999996; echo конец").await;
    assert_eq!(output.status, ToolOutcome::Ok);
    let total: usize = texts.iter().map(String::len).sum();
    assert!(total < 400_000, "{total} bytes of live output");
    assert!(
        texts.concat().ends_with("0123456789\nконец\n"),
        "{:?}",
        texts.last()
    );
}
