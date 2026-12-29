//! A command leaves the console of the program as it was: the font and the code pages. And its Russian
//! output is right although its own console has the code page of the system.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_core::config::{Check, CheckOrigin, SandboxMode};
use naparnik_core::protocol::Event;
use naparnik_core::sandbox::bwrap::repo_watch::{self, RepoWatch};
use naparnik_core::sandbox::{
    Availability, CommandSandbox, ProbeRunner, SandboxBackend, SandboxError, SandboxNotice,
    SandboxPolicy, ScanLimits,
};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolRegistry};
use naparnik_testkit::{check_console_is_left_alone, is_gone, wait_until_gone};
use naparnik_tools::command::SystemProbeRunner;
use naparnik_tools::{Checks, RunCommand};
use serde_json::json;

#[test]
fn a_command_leaves_the_console_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    check_console_is_left_alone(dir.path(), "commands_in_this_console").unwrap();
}

/// Use the real repository watch around the test command, without changing file permissions.
#[derive(Debug, Default)]
struct Watched(RepoWatch);

impl SandboxBackend for Watched {
    fn name(&self) -> &'static str {
        "watched"
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }

    fn background(&self, starts: bool) {
        self.0.background(starts);
    }

    fn command_starts(&self, policy: &SandboxPolicy) {
        self.0.command_starts(policy, ScanLimits::default());
    }

    fn command_ended(&self, policy: &SandboxPolicy) -> Option<SandboxNotice> {
        repo_watch::notice(&self.0.command_ended(policy, ScanLimits::default()))
    }
}

fn watched_project(root: &Path) -> ToolContext {
    let git = root.join(".git");
    for dir in ["objects", "refs/heads", "hooks"] {
        std::fs::create_dir_all(git.join(dir)).unwrap();
    }
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(git.join("config"), "[core]\nbare = false\n").unwrap();
    std::fs::write(root.join("sample"), "[core]\nfsmonitor = example\n").unwrap();
    let mut ctx = ToolContext::new(root.to_path_buf(), root.to_path_buf());
    let policy = SandboxPolicy {
        project_root: root.to_path_buf(),
        git_roots: vec![root.to_path_buf()],
        ..SandboxPolicy::default()
    };
    ctx.sandbox = Arc::new(CommandSandbox::new(
        SandboxMode::Required,
        policy,
        Arc::new(Watched::default()),
        &SystemProbeRunner,
    ));
    ctx
}

#[tokio::test]
async fn the_last_command_decides_the_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ToolContext::new(dir.path().to_owned(), dir.path().to_owned());
    std::fs::write(dir.path().join("build.ps1"), "Write-Host 'done'\nexit 3\n").unwrap();
    for (command, expected) in [
        ("cmd.exe /c exit 7 | Out-String", 7),
        ("cmd.exe /c exit 7; cmd.exe /c exit 7 | Out-String", 7),
        (
            "Set-ExecutionPolicy RemoteSigned -Scope Process -Force; .\\build.ps1",
            3,
        ),
        ("cmd.exe /c exit 7; Get-Item missing", 1),
        ("cmd.exe /c exit 7; Get-Item -Bogus x", 1),
        ("cmd.exe /c exit 7; Write-Output missing | Get-Item", 1),
        ("cmd.exe /c exit 7\nGet-Item missing", 1),
        ("Get-Item missing; cmd.exe /c exit 7", 7),
        ("Get-Item missing; cmd.exe /c exit 7 | Out-String", 7),
        ("cmd.exe /c exit 7; Write-Output $LASTEXITCODE", 0),
        ("cmd.exe /c exit 7; exit 3", 3),
    ] {
        let out = RunCommand.run(json!({"command": command}), &ctx).await;
        let line = format!("exit code: {expected}");
        assert_eq!(
            out.text.lines().next(),
            Some(line.as_str()),
            "{command}: {out:?}"
        );
    }
}

#[tokio::test]
async fn the_deadline_reports_the_shell_code_and_leaves_its_helper_running() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = watched_project(dir.path());
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    ctx.events = Some(tx);
    // Only this helper checks the stop file. It also exits on its own if the test fails.
    let command = "Copy-Item sample .git/config.worktree; \
        $p = Start-Process powershell -NoNewWindow -PassThru \
        -ArgumentList '-NoProfile','-Command','Start-Sleep 5; Set-Content ready yes; \
        for ($i=0; $i -lt 600 -and !(Test-Path stop); $i++) { Start-Sleep -Milliseconds 100 }; \
        if (Test-Path stop) { Copy-Item sample .git/config.worktree; Set-Content stopped yes }'; \
        $p.Id; exit 7";
    let args = json!({"command": command, "timeout_sec": 15});
    let start = Instant::now();
    let out = RunCommand.run(args, &ctx).await;
    let elapsed = start.elapsed();
    // The helper writes the same name only after it sees the stop file.
    let git = dir.path().join(".git");
    let renamed = !git.join("config.worktree").exists()
        && git.join("config.worktree.naparnik-blocked").is_file();
    // Give the task holding the job time to run before checking the helper.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let helper = out.text.lines().find_map(|s| s.trim().parse::<u32>().ok());
    let gone = helper.map(is_gone).transpose();
    std::fs::write(dir.path().join("stop"), b"stop").unwrap();
    if let Some(pid) = helper {
        wait_until_gone(pid).await.unwrap();
    }
    assert_eq!(gone.unwrap(), Some(false), "{}", out.text);
    assert!(renamed, "{}", out.text);
    assert!(dir.path().join("ready").is_file());
    assert!(dir.path().join("stopped").is_file());
    assert!(elapsed >= Duration::from_secs(15), "{elapsed:?}");
    assert_eq!(out.status, ToolOutcome::Ok, "{elapsed:?}: {}", out.text);
    assert_eq!(
        out.text.lines().next(),
        Some("exit code: 7"),
        "{}",
        out.text
    );
    assert!(out.text.contains("still running"), "{}", out.text);
    assert!(std::iter::from_fn(|| events.try_recv().ok()).any(
        |event| matches!(event, Event::Warning { message } if message.contains("ещё работают"))
    ));
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = events.recv().await {
            if matches!(event, Event::Warning { message } if message.contains("фоновая команда"))
            {
                return;
            }
        }
        panic!("missing repository notice");
    })
    .await
    .unwrap();
    assert!(git.join("config.worktree").is_file());
}

#[tokio::test]
async fn the_command_waits_for_the_helper_to_finish_before_the_deadline() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let command = "Start-Process powershell -NoNewWindow \
        -ArgumentList '-NoProfile','-Command','Start-Sleep 5; Set-Content done yes'; exit 0";
    let text = output_of(dir.path(), command).await;
    assert_eq!(text.trim(), "exit code: 0");
    assert!(dir.path().join("done").is_file());
}

/// The output of `command` run by `run_command`.
async fn output_of(dir: &Path, command: &str) -> String {
    let ctx = ToolContext::new(dir.to_path_buf(), dir.to_path_buf());
    let args = json!({"command": command, "timeout_sec": 60});
    let out = RunCommand.run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    out.text.replace("\r\n", "\n")
}

/// What `command` prints as a check after an edit: a program started without a shell.
async fn check_says(dir: &Path, command: &[&str]) -> String {
    let check = Check {
        glob: "**/*.bsl".to_owned(),
        command: command.iter().map(|&part| part.to_owned()).collect(),
        timeout_sec: 60,
        max_output: 4000,
        origin: CheckOrigin::User,
    };
    let checks = Arc::new(Checks::new(&[check], false).unwrap());
    let mut tools = ToolRegistry::new();
    let outputs = Default::default();
    naparnik_tools::register_all_with_checks(&mut tools, Some(checks), &outputs).unwrap();
    let ctx = ToolContext::new(dir.to_path_buf(), dir.to_path_buf());
    let args = json!({"path": "Module.bsl", "content": "x"});
    let out = tools.get("write_file").unwrap().run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    out.text
}

#[tokio::test]
#[ignore = "run by a_command_leaves_the_console_as_it_was in a console of its own"]
async fn commands_in_this_console() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for command in ["echo привет", "cmd /c echo привет"] {
        let out = output_of(dir, command).await;
        assert!(out.starts_with("exit code: 0\n"), "{command}: {out}");
        assert!(out.contains("привет"), "{command}: {out}");
    }
    // Stdin is empty: nobody is waited for.
    let paused = output_of(dir, "cmd /c pause; echo after").await;
    assert!(paused.ends_with("after\n"), "{paused}");

    let utf8 = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; 'привет'";
    let said = check_says(dir, &["powershell", "-NoProfile", "-Command", utf8]).await;
    assert!(said.contains("привет"), "{said}");
    // The page of a Russian Windows, whatever the page of this one is.
    let oem = "chcp 866 >nul & echo привет";
    let dir = tempfile::tempdir().unwrap();
    let said = check_says(dir.path(), &["cmd", "/d", "/c", oem]).await;
    assert!(said.contains("привет"), "{said}");
}
