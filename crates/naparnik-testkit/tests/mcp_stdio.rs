//! `naparnik-mcp` against the scripted stdio server (`mcp-test-server`). These tests live in this
//! crate because only here Cargo builds that binary and gives its path (`CARGO_BIN_EXE_*`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_core::config::{
    EnvTemplate, FilePins, McpServerConfig, McpServerName, McpServers, McpSource, McpTransport,
    Settings,
};
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::tool::{ToolContext, ToolOutcome, ToolOutput};
use naparnik_mcp::{McpManager, McpServerState, McpStartOptions};
use serde_json::json;

const SERVER_EXE: &str = env!("CARGO_BIN_EXE_mcp-test-server");

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn log_path(&self, server: &str) -> PathBuf {
        self.dir.path().join(format!("{server}.log"))
    }

    fn log(&self, server: &str) -> Vec<String> {
        std::fs::read_to_string(self.log_path(server))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The test server as `name`, logging to `<dir>/<name>.log`, with extra `env` templates.
    fn server(&self, name: &str, env: &[(&str, &str)]) -> McpServerConfig {
        let mut vars: BTreeMap<String, EnvTemplate> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), EnvTemplate::new(*v)))
            .collect();
        vars.insert(
            naparnik_testkit::mcp::LOG_ENV.to_owned(),
            EnvTemplate::new(self.log_path(name).to_string_lossy().into_owned()),
        );
        command_server(name, SERVER_EXE, &[], vars)
    }

    fn options(&self, trusted: bool, env: &[(&str, &str)]) -> McpStartOptions {
        let env: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        McpStartOptions {
            project_root: self.dir.path().to_path_buf(),
            project_trusted: trusted,
            trust_changed: false,
            env: Arc::new(env),
            trusted_files: FilePins::new(),
            sandbox: Arc::new(CommandSandbox::off()),
            hidden_env: Vec::new(),
            proxy: Arc::default(),
            renewals: naparnik_mcp::Renewals::default(),
        }
    }

    fn ctx(&self) -> ToolContext {
        ToolContext::new(self.dir.path().to_path_buf(), self.dir.path().to_path_buf())
    }
}

fn command_server(
    name: &str,
    command: &str,
    args: &[&str],
    env: BTreeMap<String, EnvTemplate>,
) -> McpServerConfig {
    McpServerConfig {
        name: McpServerName::try_from(name.to_owned()).unwrap(),
        source: McpSource::User,
        transport: McpTransport::Stdio {
            command: command.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            env,
            cwd: None,
            sandbox: false,
        },
        enabled: true,
        startup_timeout: Duration::from_secs(10),
        tool_timeout: Duration::from_secs(60),
        tools_allow: None,
        tools_deny: Vec::new(),
    }
}

fn servers(list: Vec<McpServerConfig>) -> McpServers {
    list.into_iter().map(|c| (c.name.clone(), c)).collect()
}

#[allow(clippy::panic)] // test helper: panicking fails the test
async fn call(
    manager: &McpManager,
    ctx: &ToolContext,
    name: &str,
    args: serde_json::Value,
) -> ToolOutput {
    let tool = manager
        .tools()
        .into_iter()
        .find(|t| t.spec().name == name)
        .unwrap_or_else(|| panic!("no tool {name}"));
    tool.run(args, ctx).await
}

async fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for: {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn lists_tools_and_calls_them() {
    let f = Fixture::new();
    let mut filtered = f.server("filtered", &[]);
    filtered.tools_allow = Some(vec!["e*".to_owned(), "pid".to_owned()]);
    filtered.tools_deny = vec!["env".to_owned()];
    let manager = McpManager::start(
        &servers(vec![f.server("t", &[]), filtered]),
        f.options(false, &[]),
    )
    .await;
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());

    let names: Vec<String> = manager.tools().iter().map(|t| t.spec().name).collect();
    assert!(names.contains(&"mcp__t__echo".to_owned()), "{names:?}");
    assert!(names.contains(&"mcp__t__described".to_owned()), "{names:?}");
    let filtered_names: Vec<&String> = names
        .iter()
        .filter(|n| n.starts_with("mcp__filtered__"))
        .collect();
    assert_eq!(
        filtered_names,
        ["mcp__filtered__echo", "mcp__filtered__pid"]
    );
    for name in &names {
        assert!(naparnik_core::tool::is_valid_tool_name(name), "{name}");
    }

    let status = manager.status();
    let t = status.iter().find(|s| s.name == "t").unwrap();
    assert_eq!(t.state, McpServerState::Running);
    assert_eq!((t.transport, t.source), ("stdio", McpSource::User));
    assert_eq!(t.tool_count, 11);
    assert!(t.definition_chars > 1000);
    assert!(t.pid.is_some());
    assert_eq!(
        status
            .iter()
            .find(|s| s.name == "filtered")
            .unwrap()
            .tool_count,
        2
    );
    assert_eq!(
        manager.total_definition_chars(),
        status.iter().map(|s| s.definition_chars).sum::<usize>()
    );

    let out = call(
        &manager,
        &f.ctx(),
        "mcp__t__echo",
        json!({"text": "привет"}),
    )
    .await;
    assert_eq!((out.status, out.text.as_str()), (ToolOutcome::Ok, "привет"));
    let out = call(&manager, &f.ctx(), "mcp__t__image", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Ok);
    let lines: Vec<&str> = out.text.lines().collect();
    assert_eq!(lines.len(), 3, "{}", out.text);
    assert_eq!((lines[0], lines[2]), ("before", "after"));
    assert!(
        lines[1].contains("image/png") && !lines[1].contains("iVBOR"),
        "{}",
        lines[1]
    );

    // The common size limit of tool output.
    let mut ctx = f.ctx();
    ctx.limits.max_output_chars = 500;
    let out = call(&manager, &ctx, "mcp__t__big", json!({"chars": 20000})).await;
    assert!(out.text.chars().count() < 700, "{}", out.text.len());
    assert!(f.log("t").contains(&"call big".to_owned()));
    manager.shutdown().await;
}

#[tokio::test]
async fn is_error_becomes_an_error_result() {
    let f = Fixture::new();
    let manager =
        McpManager::start(&servers(vec![f.server("t", &[])]), f.options(false, &[])).await;
    let out = call(&manager, &f.ctx(), "mcp__t__fail", json!({})).await;
    assert_eq!(
        (out.status, out.text.as_str()),
        (ToolOutcome::Error, "tool failed")
    );
    let out = call(&manager, &f.ctx(), "mcp__t__echo", json!("not an object")).await;
    assert_eq!(out.status, ToolOutcome::Error);
    manager.shutdown().await;
}

#[tokio::test]
async fn timeout_sends_a_cancellation() {
    let f = Fixture::new();
    let mut config = f.server("t", &[]);
    config.tool_timeout = Duration::from_secs(1);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    let start = Instant::now();
    let out = call(&manager, &f.ctx(), "mcp__t__slow", json!({"seconds": 30})).await;
    assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(
        out.text.contains(" t ") && out.text.contains('1'),
        "{}",
        out.text
    );
    wait_until("the server got notifications/cancelled", || {
        let log = f.log("t");
        log.contains(&"notification cancelled".to_owned())
            && log.contains(&"cancelled slow".to_owned())
    })
    .await;
    // The connection still works.
    let out = call(&manager, &f.ctx(), "mcp__t__echo", json!({"text": "ok"})).await;
    assert_eq!(out.text, "ok");
    manager.shutdown().await;
}

#[tokio::test]
async fn interrupt_sends_a_cancellation() {
    let f = Fixture::new();
    let manager =
        McpManager::start(&servers(vec![f.server("t", &[])]), f.options(false, &[])).await;
    let ctx = f.ctx();
    let cancel = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        cancel.cancel();
    });
    let start = Instant::now();
    let out = call(&manager, &ctx, "mcp__t__slow", json!({"seconds": 30})).await;
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    assert!(start.elapsed() < Duration::from_secs(5));
    wait_until("the server got notifications/cancelled", || {
        f.log("t").contains(&"cancelled slow".to_owned())
    })
    .await;
    manager.shutdown().await;
}

#[tokio::test]
async fn a_crashed_server_is_restarted_once_on_the_next_call() {
    let f = Fixture::new();
    let manager =
        McpManager::start(&servers(vec![f.server("t", &[])]), f.options(false, &[])).await;
    let first_pid = manager.status()[0].pid.unwrap();

    let out = call(&manager, &f.ctx(), "mcp__t__crash", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(f.log("t").iter().any(|line| line == "call crash"));
    // The model gets English; the screen (the display) shows Russian.
    assert!(
        out.text.starts_with("MCP server t: is not available"),
        "{}",
        out.text
    );
    assert!(out.text.contains("unknown"), "{}", out.text);
    assert!(!out.text.contains("the call was not made"), "{}", out.text);
    let screen = out.display.as_deref().unwrap();
    assert!(screen.starts_with("сервер MCP t: недоступен"), "{screen}");
    assert!(screen.contains("неизвестно"), "{screen}");
    assert!(!screen.contains("вызов не выполнен"), "{screen}");
    assert_eq!(manager.status()[0].state, McpServerState::Crashed);

    let out = call(&manager, &f.ctx(), "mcp__t__pid", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    let second_pid: u32 = out.text.parse().unwrap();
    assert_ne!(second_pid, first_pid);
    assert_eq!(manager.status()[0].state, McpServerState::Running);
    assert_eq!(manager.status()[0].pid, Some(second_pid));
    manager.shutdown().await;
}

/// The sleeper keeps stdout open after the server exits, even on Windows where it has no stdin.
#[tokio::test]
async fn a_timeout_after_a_crash_restarts_the_server_on_the_next_call() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let f = Fixture::new();
    let mut config = f.server("t", &[]);
    config.tool_timeout = Duration::from_secs(1);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    let first = manager.status()[0].pid.unwrap();
    let out = call(&manager, &f.ctx(), "mcp__t__sleeper", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    let sleeper: u32 = out.text.parse().unwrap();
    assert!(alive(sleeper));

    let out = call(&manager, &f.ctx(), "mcp__t__crash", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
    assert!(out.text.contains("unknown"), "{}", out.text);
    assert!(out.display.as_deref().unwrap().contains("неизвестно"));
    assert_eq!(manager.status()[0].state, McpServerState::Crashed);
    let out = call(&manager, &f.ctx(), "mcp__t__pid", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    let second: u32 = out.text.parse().unwrap();
    assert_ne!(second, first);
    assert_eq!(manager.status()[0].pid, Some(second));
    wait_until("the sleeper is gone", || !alive(sleeper)).await;
    manager.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn concurrent_timeouts_report_the_lost_calls_and_allow_interrupting_a_probe() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let f = Fixture::new();
    let mut config = f.server("t", &[]);
    config.tool_timeout = Duration::from_secs(1);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    let ctx = f.ctx();
    let interrupt = f.ctx();
    // On Unix the sleeper keeps both pipes open, so the pings wait for replies.
    let out = call(&manager, &ctx, "mcp__t__sleeper", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    let sleeper = out.text.parse().unwrap();
    let crash = async {
        wait_until("both calls reached the server", || {
            f.log("t").iter().filter(|s| *s == "call slow").count() == 2
        })
        .await;
        call(&manager, &ctx, "mcp__t__crash", json!({})).await
    };
    let cancel = async {
        // After the call deadline, halfway through the two-second ping.
        tokio::time::sleep(Duration::from_secs(2)).await;
        interrupt.cancel.cancel();
    };
    let (slow, interrupted, crash, ()) = tokio::join!(
        call(&manager, &ctx, "mcp__t__slow", json!({"seconds": 30})),
        call(&manager, &interrupt, "mcp__t__slow", json!({"seconds": 30})),
        crash,
        cancel,
    );
    for out in [slow, crash] {
        assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
        assert!(out.text.contains("unknown"), "{}", out.text);
        assert!(out.display.unwrap().contains("неизвестно"));
    }
    assert_eq!(
        interrupted.status,
        ToolOutcome::Error,
        "{}",
        interrupted.text
    );
    assert!(interrupted.text.contains("interrupted by the user"));
    assert_eq!(manager.status()[0].state, McpServerState::Crashed);
    wait_until("the sleeper is gone", || !alive(sleeper)).await;
    manager.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_server_behind_an_exited_launcher_survives_a_slow_call() {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
        return;
    }
    let f = Fixture::new();
    // Save stdin before the shell redirects it for the background command.
    let args = ["-c", r#"exec 3<&0; "$1" <&3 &"#, "sh", SERVER_EXE];
    let mut config = command_server("t", "sh", &args, BTreeMap::new());
    config.tool_timeout = Duration::from_secs(1);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    let launcher = manager.status()[0].pid.unwrap();
    wait_until("the launcher exited", || !alive(launcher)).await;
    let out = call(&manager, &f.ctx(), "mcp__t__pid", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    let server: u32 = out.text.parse().unwrap();
    assert_ne!(server, launcher);
    let slow = call(&manager, &f.ctx(), "mcp__t__slow", json!({"seconds": 30})).await;
    assert_eq!(slow.status, ToolOutcome::Timeout, "{}", slow.text);
    assert!(!slow.text.contains("unknown"), "{}", slow.text);
    // The guard still owns the group. Its leader must hold the PID until cleanup.
    assert_eq!(process_state(launcher), Some('Z'));
    assert_eq!(manager.status()[0].state, McpServerState::Running);
    let out = call(&manager, &f.ctx(), "mcp__t__pid", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert_eq!(out.text.parse::<u32>().unwrap(), server);
    assert_eq!(manager.status()[0].pid, Some(launcher));
    manager.shutdown().await;
}

#[tokio::test]
async fn env_is_expanded_for_the_child_only() {
    let f = Fixture::new();
    let secret = "s3cr3t-value-42";
    let config = f.server("t", &[("TOKEN", "pre-${SECRET_VAR}")]);
    let missing = f.server("missing", &[("TOKEN", "${NOT_SET_VAR}")]);
    let configured = servers(vec![config, missing]);
    let manager = McpManager::start(&configured, f.options(false, &[("SECRET_VAR", secret)])).await;

    let out = call(&manager, &f.ctx(), "mcp__t__env", json!({"name": "TOKEN"})).await;
    assert_eq!(out.text, format!("pre-{secret}"));

    // A missing variable: the server does not start; the warning names the variable only.
    assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
    assert!(
        manager.warnings()[0].contains("NOT_SET_VAR"),
        "{:?}",
        manager.warnings()
    );

    let settings = Settings {
        mcp_servers: configured,
        ..Settings::default()
    };
    for text in [
        format!("{:?}", manager.status()),
        format!("{:?}", manager.warnings()),
        format!("{settings:?}"),
        manager
            .status()
            .iter()
            .map(|s| s.state.describe())
            .collect::<Vec<_>>()
            .join("\n"),
    ] {
        assert!(!text.contains(secret), "{text}");
    }
    manager.shutdown().await;
}

#[tokio::test]
async fn untrusted_project_servers_do_not_start() {
    let f = Fixture::new();
    let mut project = f.server("proj", &[]);
    project.source = McpSource::Project;
    let mut disabled = f.server("off", &[]);
    disabled.enabled = false;
    let configured = servers(vec![project, disabled, f.server("user", &[])]);

    let manager = McpManager::start(&configured, f.options(false, &[])).await;
    let status = manager.status();
    let state = |name: &str| {
        status
            .iter()
            .find(|s| s.name == name)
            .unwrap()
            .state
            .clone()
    };
    assert_eq!(state("proj"), McpServerState::Untrusted);
    assert!(!state("proj").describe().contains("изменился"));
    assert_eq!(state("off"), McpServerState::Disabled);
    assert_eq!(state("user"), McpServerState::Running);
    assert!(
        manager
            .tools()
            .iter()
            .all(|t| t.spec().name.starts_with("mcp__user__"))
    );
    assert!(manager.warnings().is_empty());
    manager.shutdown().await;
    assert!(f.log("proj").is_empty() && !f.log_path("proj").exists());

    // Listed in trusted_projects, but the settings file changed since: not started, and the
    // state says why.
    let mut changed = f.options(false, &[]);
    changed.trust_changed = true;
    let manager = McpManager::start(&configured, changed).await;
    let proj = manager
        .status()
        .into_iter()
        .find(|s| s.name == "proj")
        .unwrap()
        .state;
    assert_eq!(proj, McpServerState::TrustChanged);
    assert!(
        proj.describe().contains("файл настроек проекта изменился"),
        "{}",
        proj.describe()
    );
    manager.shutdown().await;
    assert!(f.log("proj").is_empty());

    let manager = McpManager::start(&configured, f.options(true, &[])).await;
    let status = manager.status();
    assert_eq!(
        status.iter().find(|s| s.name == "proj").unwrap().state,
        McpServerState::Running
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn a_server_that_fails_to_start_gives_one_warning() {
    let f = Fixture::new();
    let broken = command_server("broken", "/nonexistent/mcp-server", &[], BTreeMap::new());
    let manager = McpManager::start(
        &servers(vec![broken, f.server("ok", &[])]),
        f.options(false, &[]),
    )
    .await;
    assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
    assert!(manager.warnings()[0].contains("broken"));
    let status = manager.status();
    let broken = status.iter().find(|s| s.name == "broken").unwrap();
    assert!(
        matches!(broken.state, McpServerState::Failed(_)),
        "{broken:?}"
    );
    assert_eq!(broken.tool_count, 0);
    assert!(
        manager
            .tools()
            .iter()
            .all(|t| !t.spec().name.contains("broken"))
    );
    manager.shutdown().await;
}

/// Whether `pid` is a running process (a zombie counts as gone). Linux reads `/proc`; macOS has
/// none and asks `ps` for the state letters (`Z`: zombie; no line: no such process).
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    process_state(pid).is_some_and(|state| !matches!(state, 'Z' | 'X'))
}

#[cfg(target_os = "linux")]
fn process_state(pid: u32) -> Option<char> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.trim_start().chars().next()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_state(pid: u32) -> Option<char> {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim_start()
        .chars()
        .next()
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    !naparnik_testkit::is_gone(pid).unwrap()
}

async fn server_and_grandchild(f: &Fixture) -> (McpManager, u32, u32) {
    let manager =
        McpManager::start(&servers(vec![f.server("t", &[])]), f.options(false, &[])).await;
    let server = manager.status()[0].pid.unwrap();
    let out = call(&manager, &f.ctx(), "mcp__t__sleeper", json!({})).await;
    let grandchild: u32 = out.text.parse().unwrap();
    assert!(alive(server) && alive(grandchild));
    (manager, server, grandchild)
}

#[tokio::test]
async fn shutdown_stops_the_process_tree() {
    let f = Fixture::new();
    let (manager, server, grandchild) = server_and_grandchild(&f).await;
    manager.shutdown().await;
    wait_until("server and its child are gone", || {
        !alive(server) && !alive(grandchild)
    })
    .await;
    assert_eq!(manager.status()[0].state, McpServerState::Stopped);
}

#[tokio::test]
async fn drop_stops_the_process_tree() {
    let f = Fixture::new();
    let (manager, server, grandchild) = server_and_grandchild(&f).await;
    drop(manager);
    wait_until("server and its child are gone", || {
        !alive(server) && !alive(grandchild)
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn startup_timeout_fails_the_server_and_kills_it() {
    let f = Fixture::new();
    let marker = f.dir.path().join("started");
    let script = format!("touch '{}'; exec sleep 30", marker.display());
    let mut config = command_server("hang", "sh", &["-c", &script], BTreeMap::new());
    config.startup_timeout = Duration::from_secs(1);
    let start = Instant::now();
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(marker.exists());
    let status = manager.status();
    assert_eq!(
        status[0].state,
        McpServerState::Failed("не ответил за отведённое время запуска (1 с)".to_owned())
    );
    assert_eq!(
        manager.warnings(),
        [
            "сервер MCP hang: не запустился, его инструменты недоступны: не ответил за отведённое \
          время запуска (1 с)"
        ]
    );
    // Killed when the start gave up, not later (the manager is still alive here).
    {
        let pid = status[0].pid.unwrap();
        let killed = Instant::now();
        while alive(pid) {
            assert!(
                killed.elapsed() < Duration::from_secs(2),
                "the hung server {pid} is still alive"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    drop(manager);
}

/// The server's own error text (here of `tools/list`) loses its control characters before
/// it reaches a state or a warning.
#[tokio::test]
async fn a_failed_state_and_its_warning_hold_no_control_characters() {
    let f = Fixture::new();
    let message = "bad <ESC>]0;x<BEL> <ESC>[2J \u{202e}end";
    let config = f.server("t", &[(naparnik_testkit::mcp::LIST_ERROR_ENV, message)]);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    let state = manager.status()[0].state.clone();
    let McpServerState::Failed(error) = &state else {
        panic!("{state:?}");
    };
    assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
    for text in [error.as_str(), &state.describe(), &manager.warnings()[0]] {
        assert!(!text.contains(['\x1b', '\x07', '\u{202e}']), "{text:?}");
        assert!(text.contains("bad \\x1b]0;x\\x07 \\x1b[2J"), "{text:?}");
    }
    manager.shutdown().await;
}

/// A server that does not start says why: the last lines of its stderr, however much it wrote
/// before them, without control characters and without the values of its variables.
#[tokio::test]
async fn a_server_that_does_not_start_shows_the_end_of_its_stderr() {
    let f = Fixture::new();
    let secret = "s3cr3t-value-42";
    let why = format!("token={secret}\n<ESC>[31mjava: not found");
    let env = BTreeMap::from([("TOKEN".to_owned(), EnvTemplate::new("${SECRET_VAR}"))]);
    let config = command_server("t", SERVER_EXE, &["--fail", &why], env);
    let options = f.options(false, &[("SECRET_VAR", secret)]);
    let manager = McpManager::start(&servers(vec![config]), options).await;
    let state = manager.status()[0].state.describe();
    assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
    for text in [&state, &manager.warnings()[0]] {
        assert!(text.contains("token=***"), "{text}");
        assert!(text.contains("\\x1b[31mjava: not found"), "{text}");
        // Ten lines.
        assert!(text.contains("filler line 4992"), "{text}");
        assert!(!text.contains("filler line 4991"), "{text}");
        assert!(!text.contains(secret), "{text}");
        assert!(!text.contains('\x1b'), "{text:?}");
    }
    manager.shutdown().await;
}

/// A reading that has to restart the server has the time of one call for all of it.
#[tokio::test]
async fn a_restart_counts_to_the_time_of_a_reading() {
    use naparnik_testkit::mcp::{OFFERS_ENV, RESTART_DELAY_ENV};
    let f = Fixture::new();
    let mut config = f.server("t", &[(OFFERS_ENV, "0"), (RESTART_DELAY_ENV, "6")]);
    config.startup_timeout = Duration::from_secs(60);
    config.tool_timeout = Duration::from_secs(2);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    call(&manager, &f.ctx(), "mcp__t__crash", json!({})).await;
    let args = json!({"server": "t", "address": "memo://readme"});
    let started = Instant::now();
    let out = call(&manager, &f.ctx(), "read_mcp_resource", args).await;
    assert_eq!(out.status, ToolOutcome::Timeout, "{}", out.text);
    assert!(started.elapsed() < Duration::from_secs(5));
    manager.shutdown().await;
}

/// Readings given up in the middle of a restart use the restarts up all the same, and the child of the
/// last one is not left running.
#[tokio::test]
async fn restarts_that_are_given_up_count_to_the_limit() {
    use naparnik_testkit::mcp::{OFFERS_ENV, RESTART_DELAY_ENV};
    let f = Fixture::new();
    let mut config = f.server("t", &[(OFFERS_ENV, "0"), (RESTART_DELAY_ENV, "30")]);
    config.startup_timeout = Duration::from_secs(60);
    config.tool_timeout = Duration::from_secs(1);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    call(&manager, &f.ctx(), "mcp__t__crash", json!({})).await;
    let args = json!({"server": "t", "address": "memo://readme"});
    let mut ends = Vec::new();
    for reading in 1..=5 {
        let out = call(&manager, &f.ctx(), "read_mcp_resource", args.clone()).await;
        ends.push(out.status);
        if reading < 3 {
            assert_eq!(manager.status()[0].state, McpServerState::Crashed);
        }
        #[cfg(unix)]
        {
            let child = manager.status()[0].pid.unwrap();
            wait_until("the child of the reading is gone", || !alive(child)).await;
        }
    }
    let (late, down) = (ToolOutcome::Timeout, ToolOutcome::Error);
    assert_eq!(ends, [late, late, late, down, down]);
    let state = manager.status()[0].state.clone();
    assert!(
        matches!(&state, McpServerState::Failed(e) if e.contains("после 3 перезапусков")),
        "{state:?}"
    );
    let call = naparnik_core::workmate::Invocation {
        name: "t:review".to_owned(),
        args: "a.rs".to_owned(),
    };
    let refused = manager.offers().prompt(&call).await.unwrap_err();
    assert!(refused.contains("после 3 перезапусков"), "{refused}");
    // One that was killed at once may not have come to its first line.
    let starts = f.log("t").iter().filter(|l| *l == "start").count();
    assert!(starts <= 4, "{:?}", f.log("t"));
    manager.shutdown().await;
}

/// A server that crashes on every call is started 1 + 3 times, then stays down with an
/// error naming the limit.
#[tokio::test]
async fn a_server_that_keeps_crashing_is_restarted_at_most_three_times() {
    let f = Fixture::new();
    let manager =
        McpManager::start(&servers(vec![f.server("t", &[])]), f.options(false, &[])).await;
    for attempt in 1..=6 {
        let out = call(&manager, &f.ctx(), "mcp__t__crash", json!({})).await;
        assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
        if attempt >= 4 {
            assert!(out.text.contains("after 3 restarts"), "{}", out.text);
        }
        if attempt <= 4 {
            assert!(out.text.contains("unknown"), "{}", out.text);
        } else {
            assert!(out.text.contains("the call was not made"), "{}", out.text);
            assert!(out.display.unwrap().contains("вызов не выполнен"));
        }
    }
    let starts = f.log("t").iter().filter(|l| *l == "start").count();
    assert_eq!(starts, 4, "{:?}", f.log("t"));
    let state = manager.status()[0].state.clone();
    assert!(
        matches!(&state, McpServerState::Failed(e) if e.contains("после 3 перезапусков")),
        "{state:?}"
    );
    manager.shutdown().await;
}

/// `kill_now` while a restart is under way (the new child hangs before answering) kills
/// that child at once, not when the startup timeout ends.
#[cfg(unix)]
#[tokio::test]
async fn kill_now_during_a_restart_kills_the_new_child() {
    let f = Fixture::new();
    let first = f.dir.path().join("first");
    let pid_file = f.dir.path().join("second.pid");
    let script = format!(
        "if [ -e '{first}' ]; then echo $$ > '{pid}.tmp'; mv '{pid}.tmp' '{pid}'; exec sleep 30; \
         else touch '{first}'; exec '{SERVER_EXE}'; fi",
        first = first.display(),
        pid = pid_file.display()
    );
    let mut config = command_server("t", "sh", &["-c", &script], BTreeMap::new());
    config.startup_timeout = Duration::from_secs(20);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    assert_eq!(manager.status()[0].state, McpServerState::Running);
    let out = call(&manager, &f.ctx(), "mcp__t__crash", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);

    let tool = manager
        .tools()
        .into_iter()
        .find(|t| t.spec().name == "mcp__t__pid")
        .unwrap();
    let dir = f.dir.path().to_path_buf();
    let restart = tokio::spawn(async move {
        let ctx = ToolContext::new(dir.clone(), dir);
        tool.run(json!({}), &ctx).await
    });
    wait_until("the second child started", || pid_file.exists()).await;
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(alive(pid));
    manager.kill_now();
    let start = Instant::now();
    while alive(pid) {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "the restarting child {pid} is still alive"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let out = restart.await.unwrap();
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
}

/// At most 100 tools per server, at most 20 000 characters of schema per tool; the rest
/// are dropped with one warning naming the server and the count.
#[tokio::test]
async fn too_many_tools_and_too_big_schemas_are_dropped_with_one_warning() {
    let f = Fixture::new();
    let config = f.server(
        "big",
        &[
            (naparnik_testkit::mcp::EXTRA_TOOLS_ENV, "120"),
            (naparnik_testkit::mcp::SCHEMA_CHARS_ENV, "20001"),
        ],
    );
    let manager = McpManager::start(
        &servers(vec![config, f.server("ok", &[])]),
        f.options(false, &[]),
    )
    .await;
    let names: Vec<String> = manager
        .tools()
        .iter()
        .map(|t| t.spec().name)
        .filter(|n| n.starts_with("mcp__big__"))
        .collect();
    assert_eq!(names.len(), 100, "{names:?}");
    assert!(!names.contains(&"mcp__big__huge".to_owned()));
    assert!(names.contains(&"mcp__big__echo".to_owned()));
    // 11 + 120 + 1 offered: `huge` and 31 over the cap are dropped.
    assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
    let warning = &manager.warnings()[0];
    assert!(
        warning.contains("big") && warning.contains("32"),
        "{warning}"
    );
    let status = manager.status();
    assert_eq!(
        status.iter().find(|s| s.name == "big").unwrap().tool_count,
        100
    );
    assert_eq!(
        status.iter().find(|s| s.name == "ok").unwrap().tool_count,
        11
    );
    manager.shutdown().await;
}

/// The "definitions are too big" warning comes from the manager (for the session start).
#[tokio::test]
async fn the_manager_warns_once_when_all_definitions_are_too_big() {
    let f = Fixture::new();
    let small = McpManager::start(&servers(vec![f.server("t", &[])]), f.options(false, &[])).await;
    assert_eq!(small.definitions_warning(), None);
    small.shutdown().await;

    let config = f.server(
        "wide",
        &[(naparnik_testkit::mcp::SCHEMA_CHARS_ENV, "19900")],
    );
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    assert!(manager.total_definition_chars() > naparnik_mcp::DEFINITIONS_WARN_CHARS);
    let warning = manager.definitions_warning().unwrap();
    assert!(
        warning.contains("20000") && warning.contains("tools_allow"),
        "{warning}"
    );
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());
    manager.shutdown().await;
}

/// Tools whose names become equal after sanitizing are dropped with one warning.
#[tokio::test]
async fn names_equal_after_sanitizing_give_one_warning() {
    let f = Fixture::new();
    let config = f.server("t", &[(naparnik_testkit::mcp::DUPLICATES_ENV, "1")]);
    let manager = McpManager::start(&servers(vec![config]), f.options(false, &[])).await;
    let names: Vec<String> = manager
        .tools()
        .iter()
        .map(|t| t.spec().name)
        .filter(|n| n == "mcp__t__a_b")
        .collect();
    assert_eq!(names.len(), 1);
    assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
    let warning = &manager.warnings()[0];
    assert!(
        warning.contains(" t") && warning.contains("a/b") && warning.contains("a_b"),
        "{warning}"
    );
    manager.shutdown().await;
}

/// Run by [`a_stdio_child_has_no_api_key`] in a child test process that has the key in its
/// environment (setting it in this process would need `unsafe`).
#[tokio::test]
#[ignore = "run by a_stdio_child_has_no_api_key"]
async fn stdio_child_environment_inner() {
    let Ok(key) = std::env::var("NAPARNIK_API_KEY") else {
        return;
    };
    let f = Fixture::new();
    let manager =
        McpManager::start(&servers(vec![f.server("t", &[])]), f.options(false, &[])).await;
    for name in naparnik_core::tool::SCRUBBED_ENV {
        let out = call(&manager, &f.ctx(), "mcp__t__env", json!({ "name": name })).await;
        assert_eq!(out.text, "<unset>", "{name}");
    }
    let out = call(&manager, &f.ctx(), "mcp__t__env", json!({"name": "PATH"})).await;
    assert_ne!(out.text, "<unset>");
    assert!(!format!("{:?}", manager.status()).contains(&key));
    manager.shutdown().await;
    println!("inner-mcp-env-ran");
}

/// A stdio server does not inherit `NAPARNIK_API_KEY` / `NAPARNIK_API_KEY_FILE`.
#[test]
fn a_stdio_child_has_no_api_key() {
    let exe = std::env::current_exe().unwrap();
    let output = std::process::Command::new(exe)
        .args([
            "--exact",
            "stdio_child_environment_inner",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("NAPARNIK_API_KEY", "nk-test-not-a-real-key")
        .env("NAPARNIK_API_KEY_FILE", "/nonexistent/key-file")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("inner-mcp-env-ran"), "{stdout}");
}

/// The answer of the tool `roots` of server `t`, line by line.
async fn roots_seen(manager: &McpManager, ctx: &ToolContext) -> Vec<String> {
    let out = call(manager, ctx, "mcp__t__roots", json!({})).await;
    out.text.lines().map(str::to_owned).collect()
}

#[tokio::test]
async fn a_trusted_project_gives_its_roots_and_tells_of_added_directories() {
    const CHANGED: &str = "notification roots/list_changed";
    let f = Fixture::new();
    let project = f.dir.path().join("Мой проект");
    let lib = f.dir.path().join("lib 100%");
    let mut options = f.options(true, &[]);
    options.project_root.clone_from(&project);
    std::fs::create_dir(&project).unwrap();
    let manager = McpManager::start(&servers(vec![f.server("t", &[])]), options).await;
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());

    let first = roots_seen(&manager, &f.ctx()).await;
    assert_eq!(first.len(), 2, "{first:?}");
    assert_eq!(first[0], "capability: listChanged=true");
    assert!(first[1].starts_with("file:///"), "{first:?}");
    assert!(
        first[1].ends_with("/%D0%9C%D0%BE%D0%B9%20%D0%BF%D1%80%D0%BE%D0%B5%D0%BA%D1%82"),
        "{first:?}"
    );

    manager.set_added_dirs(std::slice::from_ref(&lib)).await;
    wait_until("list_changed", || f.log("t").iter().any(|l| l == CHANGED)).await;
    let second = roots_seen(&manager, &f.ctx()).await;
    assert_eq!(second.len(), 3, "{second:?}");
    assert_eq!(second[1], first[1]);
    assert!(second[2].ends_with("/lib%20100%25"), "{second:?}");

    // The same list again says nothing; the session without the directory does.
    manager.set_added_dirs(std::slice::from_ref(&lib)).await;
    manager.set_added_dirs(&[]).await;
    wait_until("the second list_changed", || {
        f.log("t").iter().filter(|l| *l == CHANGED).count() >= 2
    })
    .await;
    assert_eq!(roots_seen(&manager, &f.ctx()).await, first);
    let told = f.log("t").iter().filter(|l| *l == CHANGED).count();
    assert_eq!(told, 2);
    manager.shutdown().await;
}

#[tokio::test]
async fn an_untrusted_project_gives_no_roots() {
    let f = Fixture::new();
    let manager =
        McpManager::start(&servers(vec![f.server("t", &[])]), f.options(false, &[])).await;
    assert_eq!(roots_seen(&manager, &f.ctx()).await, ["capability: none"]);
    manager.set_added_dirs(&[f.dir.path().to_path_buf()]).await;
    assert_eq!(roots_seen(&manager, &f.ctx()).await, ["capability: none"]);
    assert!(!f.log("t").iter().any(|l| l.contains("list_changed")));
    manager.shutdown().await;
}
