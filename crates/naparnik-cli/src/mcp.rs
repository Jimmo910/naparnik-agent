//! MCP servers of the program: starting them for a session (or for `naparnik mcp list` and
//! `doctor`) and the status text shared by `naparnik mcp list`, `/mcp` (line REPL and TUI) and
//! `doctor`. No text here holds a secret: the statuses of `naparnik-mcp` never do.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use naparnik_core::config::{McpServerConfig, McpSource, McpTransport, SystemEnv};
use naparnik_core::engine::EngineHandle;
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::workmate::Catalog;
use naparnik_mcp::{
    DEFINITIONS_WARN_CHARS, McpManager, McpServerState, McpServerStatus, McpStartOptions,
};

use crate::context::Context;
use crate::session;
use crate::text as common;

mod ending;
mod offers;
mod sign_in;
mod text;

#[cfg(test)]
pub(crate) use ending::tests::held_renewal;
pub use ending::{Starting, last_renewals};
pub use offers::resources_text;
#[cfg(test)]
pub(crate) use offers::stub;
pub use sign_in::{Way, login, logout, run_login, run_logout};
pub(crate) use text::{LOGOUT_WAITING, logout_unconfirmed};

/// The user is told after this time what the start of the servers waits for.
const SLOW: Duration = Duration::from_secs(1);

/// Where to display a complete notice until the session has its own events.
pub(crate) type StartupNotice = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// The servers that should run: those of the project file only in a trusted project.
fn to_start(ctx: &Context) -> impl Iterator<Item = &McpServerConfig> {
    let trusted = ctx.config.project_trusted;
    let servers = ctx.config.settings.mcp_servers.values();
    servers.filter(move |s| s.enabled && (trusted || s.source == McpSource::User))
}

/// The `cwd` of the sandboxed servers in the user's own settings: they see it. A project cannot open
/// a directory so.
fn user_dirs(ctx: &Context) -> Vec<PathBuf> {
    let dir = |server: &McpServerConfig| match &server.transport {
        McpTransport::Stdio {
            cwd: Some(dir),
            sandbox: true,
            ..
        } if server.source == McpSource::User => Some(ctx.config.project_root.join(dir)),
        _ => None,
    };
    to_start(ctx).filter_map(dir).collect()
}

/// The MCP servers of a start, within reach of whoever gives up waiting for it: a start may be
/// stuck where it cannot be stopped, and holds them there. It keeps no server alive itself.
#[derive(Clone, Default)]
pub struct StartingServers(Arc<Mutex<Held>>);

#[derive(Default)]
struct Held {
    given_up: bool,
    servers: Weak<McpManager>,
}

impl StartingServers {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The servers have started; those of a start given up meanwhile are killed at once.
    fn put(&self, servers: &Arc<McpManager>) {
        let mut held = self.held();
        held.servers = Arc::downgrade(servers);
        if held.given_up {
            servers.kill_now();
        }
    }

    /// Gives the start up: stops its servers, also those that have yet to start.
    pub async fn give_up(&self) {
        let servers = {
            let mut held = self.held();
            held.given_up = true;
            held.servers.upgrade()
        };
        if let Some(servers) = servers {
            servers.shutdown().await;
        }
    }
}

/// Starts the servers of the settings on the current runtime; the caller awaits the start
/// (at most the longest `startup_timeout`). Servers of the project file start only in a trusted
/// project.
pub fn spawn(ctx: &Context) -> Starting<McpManager> {
    Starting::of(start_of(ctx, false, Arc::new(crate::stderr_notice)))
}

/// `exec` shares its manager like an interactive session but has no `/mcp` command.
pub fn spawn_for_exec(ctx: &Context) -> Starting<Arc<McpManager>> {
    let starting = start_of(ctx, false, Arc::new(crate::stderr_notice));
    Starting::of(async move { Arc::new(starting.await) })
}

/// [`spawn`] for a session: the servers are also put into `reach` once they have started.
pub fn spawn_into(ctx: &Context, reach: StartingServers) -> Starting<Arc<McpManager>> {
    spawn_with_notice(ctx, reach, Arc::new(crate::stderr_notice))
}

pub(crate) fn spawn_with_notice(
    ctx: &Context,
    reach: StartingServers,
    notice: StartupNotice,
) -> Starting<Arc<McpManager>> {
    let starting = start_of(ctx, true, notice);
    Starting::of(async move {
        let servers = Arc::new(starting.await);
        reach.put(&servers);
        servers
    })
}

/// The start [`spawn`] runs; the sandbox of the servers is probed here and now.
fn start_of(
    ctx: &Context,
    interactive: bool,
    notice: StartupNotice,
) -> impl Future<Output = McpManager> + Send + use<> {
    let servers = ctx.config.settings.mcp_servers.clone();
    let sign_ins = ctx.dirs.mcp_auth_dir();
    // Its probe starts a process: only for a server that asks for it.
    let sandbox = if to_start(ctx).any(|server| server.transport.is_sandboxed()) {
        session::server_sandbox(ctx, user_dirs(ctx))
    } else {
        Arc::new(CommandSandbox::off())
    };
    let waited_for = Arc::clone(&sandbox);
    let options = start_options(ctx, sandbox);
    let mark = marker(ctx, Arc::clone(&notice));
    async move {
        let start = async {
            let mut manager =
                McpManager::prepare_with_marker(&servers, options, Some(sign_ins), mark);
            if interactive {
                manager.start_servers().await;
            } else {
                manager.start_for_command().await;
            }
            manager
        };
        told_when_slow(start, &waited_for, SLOW, &*notice).await
    }
}

fn marker(ctx: &Context, notice: StartupNotice) -> impl Fn() -> Box<dyn Send + Sync> + use<> {
    let report = marker_reporter(ctx, notice);
    move || {
        Box::new(naparnik_tools::command::Activity::with_report(
            report.clone(),
        ))
    }
}

fn marker_reporter(ctx: &Context, notice: StartupNotice) -> impl Fn() + Clone + use<> {
    let warning = Arc::clone(&ctx.marker_warning);
    move || crate::ancestry::report(&warning, &*notice)
}

fn start_options(ctx: &Context, sandbox: Arc<CommandSandbox>) -> McpStartOptions {
    McpStartOptions {
        project_root: ctx.config.project_root.clone(),
        project_trusted: ctx.config.project_trusted,
        trust_changed: ctx.config.trust_change.is_some(),
        env: Arc::new(SystemEnv),
        trusted_files: ctx.config.trusted_files.clone(),
        hidden_env: naparnik_tools::command::hidden_variables(&sandbox),
        proxy: Arc::clone(&ctx.proxy),
        renewals: ctx.renewals.clone(),
        sandbox,
    }
}

/// Waits for `start`; calls `say` once when `sandbox` is still handing out rights for it after `every`,
/// or after a later multiple of that. The line editor may already be active.
/// Only the sandbox of Windows is ever at work so long
/// ([`CommandSandbox::busy_text`]).
async fn told_when_slow<T>(
    start: impl Future<Output = T>,
    sandbox: &CommandSandbox,
    every: Duration,
    say: impl FnOnce(&str) -> bool,
) -> T {
    let mut start = std::pin::pin!(start);
    // Nothing is at work before the first look at `start`.
    while sandbox.busy_text().is_none() {
        tokio::select! {
            biased;
            done = &mut start => return done,
            () = tokio::time::sleep(every) => {}
        }
    }
    // The TUI has left the cursor behind the startup text.
    say(&format!("\n{}", text::MCP_WAITS_FOR_RIGHTS));
    start.await
}

/// Route marker warnings to this session and keep MCP roots in sync with its policy.
pub fn follow_session(manager: &Arc<McpManager>, ctx: &Context, handle: &EngineHandle) {
    ctx.marker_warning.session(&handle.tool_events);
    let mut policy = handle.policy.clone();
    let manager = Arc::downgrade(manager);
    tokio::spawn(async move {
        loop {
            let added = policy.borrow_and_update().guard().extra_roots().to_vec();
            let Some(manager) = manager.upgrade() else {
                return;
            };
            manager.set_added_dirs(&added).await;
            drop(manager);
            if policy.changed().await.is_err() {
                return;
            }
        }
    });
}

/// What the start of a session waits for: the servers [`spawn`] starts; empty without any.
pub fn starting_text(ctx: &Context) -> String {
    let names: Vec<_> = to_start(ctx).map(|s| s.name.to_string()).collect();
    if names.is_empty() {
        return String::new();
    }
    text::mcp_starting(&names.join(", "))
}

/// The status of `manager`'s servers (see [`status_text`]).
pub fn manager_text(manager: &McpManager) -> String {
    status_text(&manager.status(), manager.total_definition_chars())
}

/// [`manager_text`] of a command that shows it once: when the lists of the servers have been read, which
/// a start does not wait for if they are long.
pub async fn whole_text(manager: &McpManager) -> String {
    manager.lists_read().await;
    manager_text(manager)
}

/// `/mcp` retries failed HTTP starts and picks up sign-in changes before showing [`manager_text`]
/// and the prompts hidden by `commands`.
pub async fn session_text(manager: &McpManager, commands: &Catalog) -> String {
    manager.pick_up_sign_ins().await;
    manager_text(manager) + &offers::hidden_text(commands)
}

/// One line per server (name, transport, where it is defined, whether it runs in the sandbox, the
/// names of the variables it gets, state, the number of tools, resources and prompts unless it waits
/// for a sign-in), under it what
/// is wrong with its lists and the tools whose names the model gets shortened, then the total size of
/// the tool definitions and a warning when it is above [`DEFINITIONS_WARN_CHARS`].
pub fn status_text(servers: &[McpServerStatus], total_chars: usize) -> String {
    if servers.is_empty() {
        return format!("{}\n", text::MCP_NONE);
    }
    let mut out = format!("{}\n", text::MCP_SERVERS);
    for server in servers {
        let source = match server.source {
            McpSource::User => common::MCP_SOURCE_USER,
            McpSource::Project => common::MCP_SOURCE_PROJECT,
        };
        let labels = server
            .sandbox
            .into_iter()
            .chain(server.variables.as_deref());
        let labels: String = labels.map(|label| format!(", {label}")).collect();
        // The last lines of a failed server's stderr go under its line.
        let state = server.state.describe();
        let (state, under) = state.split_at(state.find('\n').unwrap_or(state.len()));
        let _ = writeln!(
            out,
            "  {} ({}, {source}{labels}): {state}{}{under}",
            server.name,
            server.transport,
            offers::counts(server)
        );
        out.push_str(&offers::notes(server));
        for (name, short) in &server.shortened {
            let _ = writeln!(out, "    {} {name} -> {short}", text::MCP_SHORTENED);
        }
    }
    let _ = writeln!(out, "{} {total_chars}", text::MCP_DEFINITIONS);
    if total_chars > DEFINITIONS_WARN_CHARS {
        let _ = writeln!(
            out,
            "{} {DEFINITIONS_WARN_CHARS} {}",
            text::MCP_DEFINITIONS_TOO_BIG,
            text::MCP_DEFINITIONS_TOO_BIG_HINT
        );
    }
    out
}

/// A server that should run but did not start (for `doctor`).
pub fn has_failures(servers: &[McpServerStatus]) -> bool {
    servers.iter().any(|s| {
        matches!(
            s.state,
            McpServerState::Failed(_) | McpServerState::NeedsSignIn(_)
        )
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use naparnik_core::config::SandboxMode;
    use naparnik_core::sandbox::{
        Availability, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy,
    };

    use super::*;

    #[test]
    fn a_marker_warning_before_the_session_uses_the_startup_output_once() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(dir.path(), "https://example.org", "test-only").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let report = marker_reporter(&ctx, Arc::new(move |line| tx.send(line.to_owned()).is_ok()));
        report();
        report();
        let warning = rx.try_recv().unwrap();
        assert!(warning.starts_with(common::WARNING));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_server_restart_reports_to_the_current_session() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(dir.path(), "https://example.org", "test-only").unwrap();
        let report = marker_reporter(&ctx, Arc::new(|_| panic!("unexpected startup warning")));
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        ctx.marker_warning.session(&tx);
        report();
        report();
        assert!(matches!(
            events.try_recv(),
            Ok(naparnik_core::protocol::Event::Warning { .. })
        ));
        assert!(events.try_recv().is_err());
    }

    fn server(
        name: &str,
        source: McpSource,
        state: McpServerState,
        tools: usize,
    ) -> McpServerStatus {
        McpServerStatus {
            name: name.to_owned(),
            source,
            transport: "stdio",
            sandbox: Some("без песочницы"),
            variables: None,
            state,
            tool_count: tools,
            resource_count: 0,
            more_resources: false,
            prompt_count: 0,
            more_prompts: false,
            reading: naparnik_mcp::Reading::default(),
            notes: Vec::new(),
            definition_chars: 0,
            shortened: Vec::new(),
            pid: None,
        }
    }

    #[test]
    fn status_lists_each_server_and_warns_about_big_definitions() {
        assert_eq!(
            status_text(&[], 0),
            "Серверы MCP не настроены (раздел [mcp_servers] в config.toml).\n"
        );
        let servers = [
            server("its", McpSource::User, McpServerState::Running, 3),
            server("local", McpSource::Project, McpServerState::Untrusted, 0),
        ];
        let small = status_text(&servers, DEFINITIONS_WARN_CHARS);
        assert_eq!(
            small,
            "Серверы MCP:\n  its (stdio, настройки пользователя, без песочницы): работает; инструментов: 3\n  \
             local (stdio, настройки проекта, без песочницы): не запущен: сервер из настроек проекта, а в этой сессии \
             проекту нет доверия; инструментов: 0\nОписания инструментов MCP, символов: 20000\n"
        );
        let big = status_text(&servers, DEFINITIONS_WARN_CHARS + 1);
        assert!(
            big.ends_with(
                "Описания инструментов MCP, символов: 20001\nВнимание: описания инструментов MCP \
                 больше 20000 символов. Они уходят в каждый запрос и занимают контекст; оставьте \
                 нужные через tools_allow / tools_deny.\n"
            ),
            "{big}"
        );
        assert!(!has_failures(&servers));
        for state in [
            McpServerState::Failed("e".into()),
            McpServerState::NeedsSignIn("x".into()),
        ] {
            assert!(has_failures(&[server("x", McpSource::User, state, 0)]));
        }
    }

    /// At work when the test says so.
    #[derive(Debug, Default)]
    struct BusyBackend(AtomicBool);

    impl SandboxBackend for BusyBackend {
        fn name(&self) -> &'static str {
            "busy"
        }

        fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
            Availability::Available
        }

        fn wrap(
            &self,
            _policy: &SandboxPolicy,
            argv: &[String],
        ) -> Result<Vec<String>, SandboxError> {
            Ok(argv.to_vec())
        }

        fn is_busy(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// One line when the start waits for rights, none when it is slow for another reason.
    #[tokio::test]
    async fn a_start_that_waits_for_rights_is_explained_once() {
        let backend = Arc::new(BusyBackend::default());
        let shared = Arc::clone(&backend) as Arc<dyn SandboxBackend>;
        let runner = naparnik_tools::command::SystemProbeRunner;
        let policy = SandboxPolicy::default();
        let sandbox = CommandSandbox::new(SandboxMode::Auto, policy, shared, &runner);

        let slow = async {
            for _ in 0..3 {
                tokio::time::sleep(Duration::ZERO).await;
            }
            "started"
        };
        let mut said = false;
        let done = told_when_slow(slow, &sandbox, Duration::ZERO, |_| {
            said = true;
            true
        })
        .await;
        assert_eq!((done, said), ("started", false));

        // Ends only when the user has been told.
        let (told, heard) = tokio::sync::oneshot::channel();
        let waiting = async {
            backend.0.store(true, Ordering::SeqCst);
            heard.await
        };
        let say = |message: &str| told.send(message.to_owned()).is_ok();
        let start = told_when_slow(waiting, &sandbox, Duration::ZERO, say);
        let done = tokio::time::timeout(Duration::from_secs(20), start).await;
        assert_eq!(
            done.unwrap().unwrap(),
            format!("\n{}", text::MCP_WAITS_FOR_RIGHTS)
        );
    }

    /// Only the user's own settings open the working directory of a server in the sandbox.
    #[test]
    fn the_directories_of_the_users_servers_are_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let user = ctx.dirs.user_config_file();
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        let settings = "[mcp_servers.a]\ncommand = \"x\"\nsandbox = true\ncwd = \"tools\"\n\
                        [mcp_servers.b]\ncommand = \"x\"\ncwd = \"plain\"\n\
                        [mcp_servers.c]\ncommand = \"x\"\nsandbox = true\n";
        std::fs::write(&user, settings).unwrap();
        ctx.reload().unwrap();
        assert_eq!(user_dirs(&ctx), [ctx.config.project_root.join("tools")]);
        let servers = &mut ctx.config.settings.mcp_servers;
        for server in servers.values_mut() {
            server.source = McpSource::Project;
        }
        ctx.config.project_trusted = true;
        assert!(user_dirs(&ctx).is_empty());
    }

    #[test]
    fn the_lines_of_a_failed_server_go_under_its_line() {
        let failed = McpServerState::Failed("why\n  tail".to_owned());
        let shown = status_text(&[server("x", McpSource::User, failed, 0)], 0);
        let line = "ошибка: why; инструментов: 0\n  tail\nОписания";
        assert!(shown.contains(line), "{shown}");
    }

    #[test]
    fn resources_and_prompts_are_counted_where_there_are_some() {
        let mut its = server("its", McpSource::User, McpServerState::Running, 1);
        its.resource_count = 1000;
        its.more_resources = true;
        its.prompt_count = 2;
        its.notes = vec!["список запросов неполный: нет ответа".to_owned()];
        let shown = status_text(&[its], 0);
        let line = "инструментов: 1, ресурсов: 1000 (взяты не все), запросов: 2\n    \
                    список запросов неполный: нет ответа\nОписания";
        assert!(shown.contains(line), "{shown}");
    }

    /// Nothing is said of an empty list, so one that is still to come is named.
    #[test]
    fn a_list_that_is_still_being_read_is_named() {
        let mut its = server("its", McpSource::User, McpServerState::Running, 1);
        its.reading.resources = true;
        its.prompt_count = 2;
        let shown = status_text(std::slice::from_ref(&its), 0);
        let line = "инструментов: 1, список ресурсов ещё читается, запросов: 2\nОписания";
        assert!(shown.contains(line), "{shown}");
        its.reading.resources = false;
        its.reading.prompts = true;
        let shown = status_text(&[its], 0);
        let line = "инструментов: 1, запросов: 2, список запросов ещё читается\nОписания";
        assert!(shown.contains(line), "{shown}");
    }

    /// "Needs sign-in" and a number of tools in one line would contradict each other.
    #[test]
    fn nothing_is_counted_for_a_server_that_waits_for_a_sign_in() {
        let waits = McpServerState::NeedsSignIn("its".to_owned());
        let shown = status_text(&[server("its", McpSource::User, waits.clone(), 1)], 0);
        let line = format!("): {}\nОписания", waits.describe());
        assert!(shown.contains(&line), "{shown}");
    }

    #[test]
    fn a_shortened_name_goes_under_the_line_of_its_server() {
        let mut its = server("its", McpSource::User, McpServerState::Running, 1);
        its.shortened = vec![("real".to_owned(), "short".to_owned())];
        let shown = status_text(&[its], 0);
        let line = "инструментов: 1\n    имя слишком длинное для API, модель получает короткое: \
                    real -> short\nОписания";
        assert!(shown.contains(line), "{shown}");
    }

    #[tokio::test]
    async fn only_interactive_sessions_suggest_retrying_with_mcp() {
        use naparnik_testkit::oauth::{Answers, OAuthMcpServer, OAuthScript};

        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
        site.script(|script| script.answers = Answers::Broken(503, "busy".to_owned()));
        let user = ctx.dirs.user_config_file();
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        std::fs::write(&user, format!("[mcp_servers.s]\nurl = \"{}\"\n", site.url)).unwrap();
        ctx.reload().unwrap();

        let hint = "Подключиться снова: /mcp";
        let check = |manager: &McpManager, expected| {
            assert!(has_failures(&manager.status()));
            for text in [manager_text(manager), manager.warnings().join("\n")] {
                assert!(text.contains("503"), "{text}");
                assert_eq!(text.contains(hint), expected, "{text}");
            }
        };
        check(&spawn(&ctx).await.unwrap(), false);
        check(&spawn_for_exec(&ctx).await.unwrap(), false);
        let session = spawn_into(&ctx, StartingServers::default()).await.unwrap();
        check(&session, true);
    }

    /// `sandbox = true` where commands run without a sandbox: the server is not started, and
    /// `/mcp`, `mcp list` and `doctor` say why.
    #[tokio::test]
    async fn a_sandboxed_server_is_refused_without_a_sandbox() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        let user = ctx.dirs.user_config_file();
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        let settings = "[sandbox]\nmode = \"off\"\n[mcp_servers.s]\ncommand = \"never-started\"\n\
                        sandbox = true\nenv = { A = \"${PATH}\" }\n";
        std::fs::write(&user, settings).unwrap();
        ctx.reload().unwrap();
        let manager = spawn(&ctx).await.unwrap();
        let shown = manager_text(&manager);
        let line = "  s (stdio, настройки пользователя, в песочнице, получает переменные среды: \
                    PATH): ошибка: для него задано sandbox = true, а песочница команд выключена";
        assert!(shown.contains(line), "{shown}");
        assert!(has_failures(&manager.status()));
        assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
    }
}
