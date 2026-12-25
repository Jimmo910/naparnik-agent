//! What a stdio MCP server needs before its process starts, with the scripted server
//! (`mcp-test-server`) as a real process: the trusted project files (every OS) and the sandbox of
//! commands (the real one of this OS; refused where there is none).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::config::{
    EnvTemplate, FilePins, McpServerConfig, McpServerName, McpSource, McpTransport, SandboxMode,
    pin_files,
};
use naparnik_core::sandbox::{CommandSandbox, SandboxPolicy, UnavailableBackend};
use naparnik_core::tool::{ToolContext, ToolOutcome, ToolOutput};
use naparnik_mcp::{McpManager, McpServerState, McpStartOptions};
use naparnik_tools::command::SystemProbeRunner;
use serde_json::{Value, json};

const SERVER_EXE: &str = env!("CARGO_BIN_EXE_mcp-test-server");

/// A server that writes what happened to it to `log`.
fn server(name: &str, args: &[&str], log: &Path, sandbox: bool) -> McpServerConfig {
    let log = EnvTemplate::new(log.to_str().unwrap());
    McpServerConfig {
        name: McpServerName::try_from(name.to_owned()).unwrap(),
        source: McpSource::Project,
        transport: McpTransport::Stdio {
            command: SERVER_EXE.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: BTreeMap::from([(naparnik_testkit::mcp::LOG_ENV.to_owned(), log)]),
            cwd: None,
            sandbox,
        },
        enabled: true,
        startup_timeout: Duration::from_secs(20),
        tool_timeout: Duration::from_secs(20),
        tools_allow: None,
        tools_deny: Vec::new(),
    }
}

/// The options of a trusted project without pinned files and without a sandbox.
fn options(root: &Path) -> McpStartOptions {
    McpStartOptions {
        project_root: root.to_path_buf(),
        project_trusted: true,
        trust_changed: false,
        env: Arc::new(HashMap::<String, String>::new()),
        trusted_files: FilePins::new(),
        sandbox: Arc::new(CommandSandbox::off()),
        hidden_env: Vec::new(),
        proxy: Arc::default(),
        renewals: naparnik_mcp::Renewals::default(),
    }
}

async fn start(servers: &[McpServerConfig], options: McpStartOptions) -> McpManager {
    let servers = servers.iter().map(|s| (s.name.clone(), s.clone()));
    McpManager::start(&servers.collect(), options).await
}

fn state(manager: &McpManager, name: &str) -> McpServerState {
    let status = manager.status();
    let server = status.into_iter().find(|s| s.name == name);
    server.unwrap().state
}

/// The text of the state of a server that did not start.
fn failure(manager: &McpManager, name: &str) -> String {
    match state(manager, name) {
        McpServerState::Failed(why) => why,
        other => unreachable!("{name}: {other:?}"),
    }
}

async fn call(manager: &McpManager, root: &Path, tool: &str, args: Value) -> ToolOutput {
    let tools = manager.tools();
    let tool = tools.iter().find(|t| t.spec().name == tool).unwrap();
    let ctx = ToolContext::new(root.to_path_buf(), root.to_path_buf());
    tool.run(args, &ctx).await
}

/// A project server does not start while a file its command names is not the trusted one: not at
/// the start, not after a crash. The other server and the trust are not concerned.
#[tokio::test]
async fn a_changed_file_stops_only_the_server_that_names_it() {
    const FILE: &str = "tools/rules.json";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join(FILE);
    std::fs::create_dir(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "1").unwrap();
    let argument = format!("--rules={FILE}");
    let log = root.join("a.log");
    let servers = [
        server("a", &[&argument], &log, false),
        server("b", &[], &root.join("b.log"), false),
    ];
    let command = vec![SERVER_EXE.to_owned(), argument];
    let trusted = || McpStartOptions {
        trusted_files: pin_files([(command.clone(), Path::new(""))], root),
        ..options(root)
    };
    let starts = || {
        let log = std::fs::read_to_string(&log).unwrap_or_default();
        log.lines().filter(|line| *line == "start").count()
    };
    let before = trusted();
    let pins = before.trusted_files.clone();

    let manager = start(&servers, before).await;
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());
    // Changed while the server runs: found at the restart.
    std::fs::write(&file, "2").unwrap();
    let echo = json!({"text": "ok"});
    let out = call(&manager, root, "mcp__a__echo", echo.clone()).await;
    assert_eq!(out.text, "ok", "a running server goes on");
    call(&manager, root, "mcp__a__crash", json!({})).await;
    let out = call(&manager, root, "mcp__a__echo", echo.clone()).await;
    assert_eq!(out.status, ToolOutcome::Error);
    let expected = format!("the project file {FILE} in its command is not the one");
    assert!(out.text.contains(&expected), "{}", out.text);
    assert!(out.display.unwrap().contains("/trust"));
    assert!(failure(&manager, "a").contains(FILE));
    let out = call(&manager, root, "mcp__b__echo", echo).await;
    assert_eq!(out.text, "ok");
    manager.shutdown().await;
    assert_eq!(starts(), 1);

    // The next session, and one whose trust is older than the pins of servers.
    for trusted_files in [pins, FilePins::new()] {
        let options = McpStartOptions {
            trusted_files,
            ..options(root)
        };
        let manager = start(&servers, options).await;
        assert!(failure(&manager, "a").contains(FILE));
        assert_eq!(state(&manager, "b"), McpServerState::Running);
        let warnings = manager.warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].starts_with("сервер MCP a: ") && warnings[0].contains(FILE));
        manager.shutdown().await;
    }
    assert_eq!(starts(), 1);

    // Confirmed as it is now.
    let manager = start(&servers, trusted()).await;
    assert_eq!(state(&manager, "a"), McpServerState::Running);
    manager.shutdown().await;
    assert_eq!(starts(), 2);
}

/// `../rules.json` from `tools`, after a command put a link in place of that directory: the server
/// would open another file than the one compared by its name.
#[cfg(unix)]
#[tokio::test]
async fn a_link_in_place_of_the_servers_directory_stops_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("tools")).unwrap();
    std::fs::create_dir_all(root.join("other/dir")).unwrap();
    std::fs::write(root.join("rules.json"), "1").unwrap();
    std::fs::write(root.join("other/rules.json"), "2").unwrap();
    let log = root.join("a.log");
    let mut server = server("a", &["../rules.json"], &log, false);
    if let McpTransport::Stdio { cwd, .. } = &mut server.transport {
        *cwd = Some(PathBuf::from("tools"));
    }
    let command = vec![SERVER_EXE.to_owned(), "../rules.json".to_owned()];
    let pins = pin_files([(command, Path::new("tools"))], root);
    let trusted = || McpStartOptions {
        trusted_files: pins.clone(),
        ..options(root)
    };
    let manager = start(std::slice::from_ref(&server), trusted()).await;
    assert_eq!(state(&manager, "a"), McpServerState::Running);
    manager.shutdown().await;
    std::fs::remove_file(&log).unwrap();

    std::fs::rename(root.join("tools"), root.join("old")).unwrap();
    std::os::unix::fs::symlink("other/dir", root.join("tools")).unwrap();
    let manager = start(&[server], trusted()).await;
    assert!(failure(&manager, "a").contains("rules.json"));
    manager.shutdown().await;
    assert!(!log.exists());
}

/// `sandbox = true` where there is no sandbox: the server does not start at all.
#[tokio::test]
async fn without_a_sandbox_a_sandboxed_server_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("s.log");
    let unavailable = |mode| {
        let reason = "нет механизма".to_owned();
        let backend = Arc::new(UnavailableBackend { reason });
        CommandSandbox::new(mode, SandboxPolicy::default(), backend, &SystemProbeRunner)
    };
    for (sandbox, why) in [
        (CommandSandbox::off(), "выключена"),
        (unavailable(SandboxMode::Auto), "нет механизма"),
        (unavailable(SandboxMode::Required), "нет механизма"),
    ] {
        let options = McpStartOptions {
            sandbox: Arc::new(sandbox),
            ..options(dir.path())
        };
        let manager = start(&[server("s", &[], &log, true)], options).await;
        assert!(failure(&manager, "s").contains(why), "{why}");
        assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
        assert!(manager.tools().is_empty());
        manager.shutdown().await;
    }
    assert!(!log.exists());
}

/// What a server does to its console is not seen in the one of the program.
#[cfg(windows)]
#[test]
fn a_server_leaves_the_console_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    naparnik_testkit::check_console_is_left_alone(dir.path(), "a_server_in_this_console").unwrap();
}

/// The server is started by a script, as `npx` is, and Windows PowerShell runs there first and changes
/// the code page of the console it shares with the server.
#[cfg(windows)]
#[tokio::test]
#[ignore = "run by a_server_leaves_the_console_as_it_was in a console of its own"]
async fn a_server_in_this_console() {
    const SCRIPT: &str = "@echo off\r\n\
        powershell -NoProfile -NonInteractive -Command \
        \"[Console]::OutputEncoding = [Text.Encoding]::UTF8\" <nul >nul\r\n\
        powershell -NoProfile -NonInteractive -Command \
        \"[Console]::OutputEncoding.CodePage\" <nul >\"%PAGE%\" 2>&1\r\n\
        \"%SERVER%\"\r\n";
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (script, page) = (root.join("server.cmd"), root.join("page.txt"));
    std::fs::write(&script, SCRIPT).unwrap();
    let mut started = server("s", &[], &root.join("s.log"), false);
    // The script is not a file of the project that has to be trusted.
    started.source = McpSource::User;
    started.startup_timeout = Duration::from_secs(60);
    if let McpTransport::Stdio { command, env, .. } = &mut started.transport {
        *command = script.to_str().unwrap().to_owned();
        let server = EnvTemplate::new(SERVER_EXE);
        env.insert("SERVER".to_owned(), server);
        let page = EnvTemplate::new(page.to_str().unwrap());
        env.insert("PAGE".to_owned(), page);
    }
    let manager = start(&[started], options(root)).await;
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());
    let out = call(&manager, root, "mcp__s__echo", json!({"text": "привет"})).await;
    assert_eq!(out.text, "привет");
    manager.shutdown().await;
    // The change was made, in the console of the server. Not asked of `chcp`: it shows the input page,
    // and PowerShell changes the output page.
    let page = std::fs::read(&page).unwrap();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("65001"), "{page}");
}

/// A project with the real sandbox of this OS.
#[cfg(unix)]
struct Place {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    project: PathBuf,
}

#[cfg(unix)]
impl Place {
    fn new() -> Self {
        // Outside the host's `/tmp`: the sandbox of Linux has its own.
        let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        for dir in ["project", "outside", "tmp"] {
            std::fs::create_dir(base.join(dir)).unwrap();
        }
        Self {
            _tmp: tmp,
            project: base.join("project"),
            base,
        }
    }

    /// `None` where it does not work, unless the host says it must.
    fn sandbox(&self) -> Option<Arc<CommandSandbox>> {
        use naparnik_core::config::{Dirs, SandboxSettings};
        let home = self.base.join("home");
        let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
        std::fs::create_dir_all(&dirs.data).unwrap();
        let policy = SandboxPolicy::build(naparnik_core::sandbox::PolicyInputs {
            project_root: &self.project,
            home: Some(&home),
            dirs: &dirs,
            protected_files: &[],
            temp_dir: &self.base.join("tmp"),
            settings: &SandboxSettings::default(),
        });
        let sandbox = naparnik_tools::command::command_sandbox(SandboxMode::Auto, policy);
        if sandbox.is_active() {
            return Some(Arc::new(sandbox));
        }
        let required = std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_some();
        assert!(!required, "{}", sandbox.status_line());
        None
    }
}

/// The server answers from the sandbox and writes in the project, but not outside of it, where the
/// same server without the sandbox does. Hidden variables do not reach it, its own do.
#[cfg(unix)]
#[tokio::test]
async fn a_sandboxed_server_answers_and_writes_only_in_the_project() {
    let place = Place::new();
    let Some(sandbox) = place.sandbox() else {
        return;
    };
    let root = place.project.as_path();
    let outside = |name: &str| place.base.join("outside").join(name);
    let mut inside = server("inside", &[], &root.join("in.log"), true);
    if let McpTransport::Stdio { env, .. } = &mut inside.transport {
        let own = EnvTemplate::new("own value");
        env.insert("CARGO_PKG_VERSION".to_owned(), own);
    }
    let servers = [
        inside,
        server("closed", &[], &outside("closed.log"), true),
        server("plain", &[], &outside("plain.log"), false),
    ];
    let options = McpStartOptions {
        sandbox,
        // Cargo sets both for a test.
        hidden_env: ["CARGO_PKG_NAME", "CARGO_PKG_VERSION"]
            .map(str::to_owned)
            .to_vec(),
        ..options(root)
    };
    let manager = start(&servers, options).await;
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());
    for name in ["inside", "closed", "plain"] {
        let tool = format!("mcp__{name}__echo");
        let out = call(&manager, root, &tool, json!({"text": "ответ"})).await;
        assert_eq!(out.text, "ответ", "{name}");
    }
    assert!(root.join("in.log").exists());
    assert!(!outside("closed.log").exists());
    assert!(outside("plain.log").exists());

    for (tool, variable, value) in [
        ("mcp__inside__env", "CARGO_PKG_NAME", "<unset>"),
        ("mcp__inside__env", "CARGO_PKG_VERSION", "own value"),
        ("mcp__plain__env", "CARGO_PKG_NAME", "naparnik-testkit"),
    ] {
        let out = call(&manager, root, tool, json!({"name": variable})).await;
        assert_eq!(out.text, value, "{tool} {variable}");
    }
    manager.shutdown().await;
}

/// Linux: a server whose `cwd` its sandbox does not show is refused, not started elsewhere; a path in
/// `args` that it does not see is named with the setting, and the server starts.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_hidden_directory_or_argument_of_a_server_is_told() {
    let place = Place::new();
    let Some(sandbox) = place.sandbox() else {
        return;
    };
    let root = place.project.as_path();
    let outside = place.base.join("outside");
    let script = outside.join("server.js");
    std::fs::write(&script, "x").unwrap();
    let mut elsewhere = server("elsewhere", &[], &root.join("a.log"), true);
    if let McpTransport::Stdio { cwd, .. } = &mut elsewhere.transport {
        *cwd = Some(outside.clone());
    }
    let named = server(
        "named",
        &[script.to_str().unwrap()],
        &root.join("b.log"),
        true,
    );
    let options = McpStartOptions {
        sandbox,
        ..options(root)
    };
    let args = ["--fail", "no such module", script.to_str().unwrap()];
    let broken = server("broken", &args, &root.join("c.log"), true);
    let manager = start(&[elsewhere, named, broken], options).await;
    let warnings = manager.warnings();
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    let said = |name: &str, text: &str| {
        let is_it = |line: &String| line.contains(name) && line.contains(text);
        assert!(warnings.iter().any(is_it), "{name}: {warnings:?}");
    };
    said("elsewhere", outside.to_str().unwrap());
    let setting = format!("readable = [\"{}\"]", script.display());
    said("named", &setting);
    // The one that failed: the setting and its stderr, each once, also in `/mcp` and `doctor`.
    said("broken", &setting);
    let why = failure(&manager, "broken");
    for text in [setting.as_str(), "no such module"] {
        assert_eq!(why.matches(text).count(), 1, "{text}: {why}");
    }
    assert!(!root.join("a.log").exists());
    assert!(root.join("b.log").exists());
    manager.shutdown().await;
}

/// Linux: a server in the sandbox is told only of the added directories it sees: not of one added
/// after its start. A server outside the sandbox is told of all.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_sandboxed_server_is_told_only_of_roots_it_sees() {
    let place = Place::new();
    let Some(sandbox) = place.sandbox() else {
        return;
    };
    let root = place.project.as_path();
    let (early, late) = (place.base.join("early"), place.base.join("outside"));
    std::fs::create_dir(&early).unwrap();
    sandbox.add_root(&early, None).unwrap();
    let servers = [
        server("inside", &[], &root.join("a.log"), true),
        server("plain", &[], &root.join("b.log"), false),
    ];
    let options = McpStartOptions {
        sandbox,
        ..options(root)
    };
    let manager = start(&servers, options).await;
    manager.set_added_dirs(&[early, late]).await;
    for (tool, told_of_late) in [("mcp__inside__roots", false), ("mcp__plain__roots", true)] {
        let out = call(&manager, root, tool, json!({})).await.text;
        let told = |name: &str| out.lines().any(|line| line.ends_with(name));
        assert!(told("/project") && told("/early"), "{tool}: {out}");
        assert_eq!(told("/outside"), told_of_late, "{tool}: {out}");
    }
    manager.shutdown().await;
}

/// (process, parent) of every process that is not a zombie.
#[cfg(unix)]
fn processes() -> Vec<(u32, u32)> {
    let out = std::process::Command::new("ps")
        .args(["-ax", "-o", "pid=", "-o", "ppid=", "-o", "stat="])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let process = |line: &str| {
        let mut words = line.split_whitespace();
        let ids: (u32, u32) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
        (!words.next()?.starts_with('Z')).then_some(ids)
    };
    text.lines().filter_map(process).collect()
}

/// The end of the session leaves nothing of a sandboxed server: neither the sandbox's own
/// processes, nor what the server started, nor the sandbox's directory for temporary files.
#[cfg(unix)]
#[tokio::test]
async fn the_end_of_the_session_stops_the_whole_tree_of_a_sandboxed_server() {
    let place = Place::new();
    let Some(sandbox) = place.sandbox() else {
        return;
    };
    let root = place.project.as_path();
    let options = McpStartOptions {
        sandbox,
        ..options(root)
    };
    let log = root.join("s.log");
    let manager = start(&[server("s", &[], &log, true)], options).await;
    let out = call(&manager, root, "mcp__s__sleeper", json!({})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);

    let temporary = place.base.join("home/.local/share/naparnik/sandbox-tmp");
    let directories = || std::fs::read_dir(&temporary).map_or(0, Iterator::count);
    // Only the sandbox of Linux has one.
    let made = usize::from(cfg!(target_os = "linux"));
    assert_eq!(directories(), made);

    let all = processes();
    let mut tree = vec![manager.status()[0].pid.unwrap()];
    let mut next = 0;
    while let Some(parent) = tree.get(next).copied() {
        let children = all.iter().filter(|(_, of)| *of == parent);
        tree.extend(children.map(|(pid, _)| *pid));
        next += 1;
    }
    assert!(tree.len() > 1, "the server and what it started: {tree:?}");
    manager.shutdown().await;
    let started = std::time::Instant::now();
    while processes().iter().any(|(pid, _)| tree.contains(pid)) {
        assert!(started.elapsed() < Duration::from_secs(10), "{tree:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(directories(), 0);
}
