#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Checks after edits (`[[checks]]`): run after a successful `edit_file` / `write_file` on a
//! matching path, output appended to the result. Unix only: the checks here are small `sh`
//! scripts; the code itself builds for Windows too.
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_core::config::{Check, CheckOrigin, SandboxMode};
use naparnik_core::protocol::Event;
use naparnik_core::sandbox::{
    Availability, CommandSandbox, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy,
};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolOutput, ToolRegistry};
use naparnik_tools::Checks;
use naparnik_tools::command::SystemProbeRunner;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const SEPARATOR: &str = "--- check after the edit:";

fn check(glob: &str, command: &[&str], origin: CheckOrigin) -> Check {
    Check {
        glob: glob.to_owned(),
        command: command.iter().map(|s| (*s).to_owned()).collect(),
        timeout_sec: 30,
        max_output: 4000,
        origin,
    }
}

/// A check that creates `<file><suffix>` when it runs.
fn marker(suffix: &str, origin: CheckOrigin) -> Check {
    let script = format!("touch \"$1{suffix}\"");
    check("**/*.bsl", &["sh", "-c", &script, "sh", "{path}"], origin)
}

struct Project {
    _dir: TempDir,
    root: PathBuf,
    tools: ToolRegistry,
}

fn project(checks: &[Check], trusted: bool) -> Project {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let mut tools = ToolRegistry::new();
    let checks = Arc::new(Checks::new(checks, trusted).unwrap());
    let outputs = Default::default();
    naparnik_tools::register_all_with_checks(&mut tools, Some(checks), &outputs).unwrap();
    Project {
        _dir: dir,
        root,
        tools,
    }
}

impl Project {
    fn ctx(&self) -> ToolContext {
        ToolContext::new(self.root.clone(), self.root.clone())
    }

    /// A context whose events (for call `c1`) can be read.
    fn ctx_with_events(&self) -> (ToolContext, UnboundedReceiver<Event>) {
        let (tx, rx) = unbounded_channel();
        let mut ctx = self.ctx().for_call("c1");
        ctx.events = Some(tx);
        (ctx, rx)
    }

    fn tool(&self, name: &str) -> Arc<dyn Tool> {
        self.tools.get(name).unwrap()
    }

    async fn write(&self, ctx: &ToolContext, path: &str, content: &str) -> ToolOutput {
        let args = json!({"path": path, "content": content});
        self.tool("write_file").run(args, ctx).await
    }
}

fn drain(rx: &mut UnboundedReceiver<Event>) -> Vec<Event> {
    let mut out = Vec::new();
    while let Ok(event) = rx.try_recv() {
        out.push(event);
    }
    out
}

/// A sandbox whose commands see only the given places (as under bwrap); here they run without
/// any isolation.
#[derive(Debug)]
struct Narrow(Vec<PathBuf>);

impl SandboxBackend for Narrow {
    fn name(&self) -> &'static str {
        "narrow"
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }

    fn view(&self, _policy: &SandboxPolicy) -> Option<Vec<PathBuf>> {
        Some(self.0.clone())
    }
}

/// A check that fails on a file the sandbox does not show gets the hint of `run_command`; one that
/// ends well does not, nor one that ran without the sandbox.
#[tokio::test]
async fn a_failed_check_is_told_what_the_sandbox_hides() {
    let outside = tempfile::tempdir().unwrap();
    let jar = fs::canonicalize(outside.path()).unwrap().join("server.jar");
    fs::write(&jar, "x").unwrap();
    let jar = jar.display().to_string();
    let hint = format!("[sandbox] {jar} exists");
    for (code, mode, is_told) in [
        (1, SandboxMode::Auto, true),
        (0, SandboxMode::Auto, false),
        (1, SandboxMode::Off, false),
    ] {
        let script = format!("echo \"Unable to access jarfile $1\"; exit {code}");
        let command = ["sh", "-c", &script, "sh", &jar];
        let p = project(&[check("**/*.bsl", &command, CheckOrigin::User)], false);
        let (mut ctx, mut events) = p.ctx_with_events();
        let policy = SandboxPolicy {
            project_root: p.root.clone(),
            ..SandboxPolicy::default()
        };
        ctx.sandbox = Arc::new(CommandSandbox::new(
            mode,
            policy,
            Arc::new(Narrow(vec![p.root.clone()])),
            &SystemProbeRunner,
        ));
        let out = p.write(&ctx, "a.bsl", "x\n").await;
        assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
        assert_eq!(out.text.contains(&hint), is_told, "{code} {}", out.text);
        // The screen gets it in its own words, as a notice.
        assert!(!out.display.unwrap().contains(&hint));
        let noticed = drain(&mut events)
            .iter()
            .any(|event| matches!(event, Event::Notice { message } if message.contains(&jar)));
        assert_eq!(noticed, is_told, "{code}");
    }
}

#[tokio::test]
async fn check_output_is_appended_and_a_failing_check_keeps_the_edit_ok() {
    let script = "echo \"checked $1\"; echo oops >&2; exit 3";
    let p = project(
        &[check(
            "**/*.bsl",
            &["sh", "-c", script, "sh", "{path}"],
            CheckOrigin::User,
        )],
        false,
    );
    let ctx = p.ctx();
    let file = p.root.join("src").join("a.bsl");

    let out = p.write(&ctx, "src/a.bsl", "Процедура А()\n").await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(
        out.text.starts_with("file created: src/a.bsl\n"),
        "{}",
        out.text
    );
    let block = format!(
        "\n\n{SEPARATOR} sh -c \"{script}\" sh {} ---\nexit code: 3\nchecked {}\noops\n",
        file.display(),
        file.display()
    );
    assert!(out.text.ends_with(&block), "{}", out.text);
    // The model gets the block in English, the screen (the display) in Russian.
    let shown = block.replace(SEPARATOR, "--- проверка после правки:");
    assert!(out.display.unwrap().ends_with(&shown));

    // edit_file too (after reading the file).
    let read = p.tool("read_file");
    let r = read.run(json!({"path": "src/a.bsl"}), &ctx).await;
    assert_eq!(r.status, ToolOutcome::Ok);
    let args = json!({"path": "src/a.bsl", "old_string": "А()", "new_string": "Б()"});
    let out = p.tool("edit_file").run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(
        out.text.starts_with("file changed: src/a.bsl"),
        "{}",
        out.text
    );
    assert!(out.text.ends_with(&block), "{}", out.text);

    // A path the glob does not match: no check.
    let out = p.write(&ctx, "notes.txt", "x").await;
    assert_eq!(out.status, ToolOutcome::Ok);
    assert!(!out.text.contains(SEPARATOR), "{}", out.text);
}

#[tokio::test]
async fn a_failed_edit_runs_no_check() {
    let p = project(&[marker(".ran", CheckOrigin::User)], false);
    let ctx = p.ctx();
    fs::write(p.root.join("a.bsl"), "old\n").unwrap();
    // Not read first: the edit is refused.
    let args = json!({"path": "a.bsl", "old_string": "old", "new_string": "new"});
    let out = p.tool("edit_file").run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(!out.text.contains(SEPARATOR));
    assert!(!p.root.join("a.bsl.ran").exists());
    // The same check runs after a successful write.
    assert_eq!(p.write(&ctx, "b.bsl", "x").await.status, ToolOutcome::Ok);
    assert!(p.root.join("b.bsl.ran").exists());
}

#[tokio::test]
async fn path_with_spaces_stays_one_argument() {
    let p = project(
        &[check(
            "**/*.bsl",
            &["printf", "[%s]\\n", "{path}", "--file={path}"],
            CheckOrigin::User,
        )],
        false,
    );
    let out = p.write(&p.ctx(), "my dir/a b.bsl", "x").await;
    assert_eq!(out.status, ToolOutcome::Ok);
    let file = p.root.join("my dir").join("a b.bsl");
    let expected = format!(
        "exit code: 0\n[{}]\n[--file={}]\n",
        file.display(),
        file.display()
    );
    assert!(out.text.ends_with(&expected), "{}", out.text);
}

#[tokio::test]
async fn dir_with_spaces_and_russian_names_stays_one_argument() {
    let p = project(
        &[check(
            "**/*.bsl",
            &["printf", "[%s]\\n", "{dir}", "--srcDir={dir}"],
            CheckOrigin::User,
        )],
        false,
    );
    let out = p
        .write(&p.ctx(), "Мои модули/Общий модуль/a.bsl", "x")
        .await;
    assert_eq!(out.status, ToolOutcome::Ok);
    let dir = p.root.join("Мои модули").join("Общий модуль");
    let expected = format!(
        "exit code: 0\n[{}]\n[--srcDir={}]\n",
        dir.display(),
        dir.display()
    );
    assert!(out.text.ends_with(&expected), "{}", out.text);
}

fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn timeout_kills_the_whole_check_tree_and_says_so() {
    // The check records its own pid and that of a grandchild sleeper, then waits.
    let script = "echo $$ > \"$1.pids\"; sleep 30 & echo $! >> \"$1.pids\"; echo started; wait";
    let mut slow = check(
        "**/*.bsl",
        &["sh", "-c", script, "sh", "{path}"],
        CheckOrigin::User,
    );
    slow.timeout_sec = 1;
    let p = project(&[slow], false);
    let started = Instant::now();
    let out = p.write(&p.ctx(), "a.bsl", "x").await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(
        out.text
            .contains("the check did not finish in 1 s and was stopped by the timeout"),
        "{}",
        out.text
    );
    assert!(out.text.ends_with("started\n"), "{}", out.text);

    let pids = fs::read_to_string(p.root.join("a.bsl.pids")).unwrap();
    let pids: Vec<&str> = pids.lines().collect();
    assert_eq!(pids.len(), 2, "{pids:?}");
    let deadline = Instant::now() + Duration::from_secs(5);
    while pids.iter().any(|pid| alive(pid)) {
        assert!(Instant::now() < deadline, "still alive: {pids:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn untrusted_project_checks_are_skipped_with_one_warning_per_session() {
    let checks = [
        marker(".project", CheckOrigin::Project),
        marker(".user", CheckOrigin::User),
    ];
    let p = project(&checks, false);
    let (ctx, mut rx) = p.ctx_with_events();
    for name in ["a.bsl", "b.bsl"] {
        assert_eq!(p.write(&ctx, name, "x").await.status, ToolOutcome::Ok);
        assert!(!p.root.join(format!("{name}.project")).exists());
        assert!(
            p.root.join(format!("{name}.user")).exists(),
            "user checks always run"
        );
    }
    let warnings: Vec<String> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            Event::Warning { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("без доверия"), "{}", warnings[0]);
    assert!(!warnings[0].contains("изменился"), "{}", warnings[0]);

    // Listed in trusted_projects, but the settings file changed since: the warning says so.
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let mut tools = ToolRegistry::new();
    let changed = Checks::new(&checks, false)
        .unwrap()
        .with_trust_changed(true);
    let (changed, outputs) = (Some(Arc::new(changed)), Default::default());
    naparnik_tools::register_all_with_checks(&mut tools, changed, &outputs).unwrap();
    let changed = Project {
        _dir: dir,
        root,
        tools,
    };
    let (ctx, mut rx) = changed.ctx_with_events();
    assert_eq!(
        changed.write(&ctx, "a.bsl", "x").await.status,
        ToolOutcome::Ok
    );
    assert!(!changed.root.join("a.bsl.project").exists());
    let warnings: Vec<String> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            Event::Warning { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("файл настроек проекта изменился"),
        "{}",
        warnings[0]
    );

    // A trusted project runs them, without a warning.
    let p = project(&checks, true);
    let (ctx, mut rx) = p.ctx_with_events();
    assert_eq!(p.write(&ctx, "a.bsl", "x").await.status, ToolOutcome::Ok);
    assert!(p.root.join("a.bsl.project").exists());
    assert!(
        !drain(&mut rx)
            .iter()
            .any(|e| matches!(e, Event::Warning { .. }))
    );
}

#[tokio::test]
async fn the_activity_line_shows_the_check() {
    let p = project(
        &[check("*.bsl", &["sh", "-c", "exit 2"], CheckOrigin::User)],
        false,
    );
    let (ctx, mut rx) = p.ctx_with_events();
    assert_eq!(p.write(&ctx, "a.bsl", "x").await.status, ToolOutcome::Ok);
    let deltas: Vec<(String, String)> = drain(&mut rx)
        .into_iter()
        .filter_map(|e| match e {
            Event::ToolOutputDelta { call_id, text } => Some((call_id, text)),
            _ => None,
        })
        .collect();
    assert_eq!(
        deltas,
        [
            ("c1".to_owned(), "проверка: sh -c \"exit 2\"\n".to_owned()),
            ("c1".to_owned(), "проверка: exit code: 2\n".to_owned()),
        ]
    );
}

#[tokio::test]
async fn check_output_is_capped_at_max_output() {
    let mut noisy = check(
        "*.bsl",
        &[
            "sh",
            "-c",
            "i=0; while [ $i -lt 500 ]; do echo line$i; i=$((i+1)); done",
        ],
        CheckOrigin::User,
    );
    noisy.max_output = 200;
    let p = project(&[noisy], false);
    let out = p.write(&p.ctx(), "a.bsl", "x").await;
    let block = &out.text[out.text.find(SEPARATOR).unwrap()..];
    assert!(
        block.contains("line0\n") && block.contains("line499\n"),
        "{block}"
    );
    assert!(!block.contains("line250\n"), "{block}");
    assert!(block.chars().count() < 600, "{block}");
}

/// Run by [`the_check_environment_has_no_api_key`] in a child test process that has the key in
/// its environment (setting it in this process would need `unsafe`).
#[tokio::test]
#[ignore = "run by the_check_environment_has_no_api_key"]
async fn check_environment_inner() {
    let Ok(key) = std::env::var("NAPARNIK_API_KEY") else {
        return;
    };
    let p = project(
        &[check(
            "*.bsl",
            &["sh", "-c", "echo key=${NAPARNIK_API_KEY:-unset}"],
            CheckOrigin::User,
        )],
        false,
    );
    let out = p.write(&p.ctx(), "a.bsl", "x").await;
    assert!(
        out.text.ends_with("exit code: 0\nkey=unset\n"),
        "{}",
        out.text
    );
    assert!(!out.text.contains(&key));
    println!("inner-check-ran");
}

#[test]
fn the_check_environment_has_no_api_key() {
    let exe = std::env::current_exe().unwrap();
    let output = std::process::Command::new(exe)
        .args([
            "--exact",
            "check_environment_inner",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("NAPARNIK_API_KEY", "nk-test-not-a-real-key")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("inner-check-ran"), "{stdout}");
}

/// The file the check got is the one written (relative paths resolve against `cwd`).
#[tokio::test]
async fn relative_paths_resolve_against_cwd() {
    let p = project(&[marker(".ran", CheckOrigin::User)], false);
    fs::create_dir_all(p.root.join("sub")).unwrap();
    let ctx = ToolContext::new(p.root.join("sub"), p.root.clone());
    assert_eq!(p.write(&ctx, "a.bsl", "x").await.status, ToolOutcome::Ok);
    assert!(Path::new(&p.root.join("sub").join("a.bsl.ran")).exists());
}
