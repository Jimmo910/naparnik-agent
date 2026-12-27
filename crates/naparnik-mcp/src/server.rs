//! One configured server: starting it (child process or HTTP), its state, restarts after a crash
//! (at most [`MAX_RESTARTS`] per session), and stopping it with its whole process tree.

mod attempt;
mod remote;
mod stream;
mod texts;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::Duration;

use naparnik_core::config::{
    EnvSource, EnvTemplate, FilePins, McpServerConfig, McpTransport, SecretValue,
};
use naparnik_core::proxy::ProxyChoice;
use naparnik_core::sandbox::{CommandSandbox, SandboxNotice};
use naparnik_core::tool::WeakSharedTools;
use process_wrap::tokio::ChildWrapper;
use rmcp::service::{Peer, RoleClient, RunningService, ServiceExt};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use crate::launch::{self, Problem};
use crate::lists::List;
use crate::oauth::{Records, Renewal, Renewals};
use crate::offers::Offered;
use crate::roots::{self, Client, Roots};
use crate::secrets::Secrets;
use crate::stderr::{self, Stderr};
use crate::{model_text, text};
pub(crate) use remote::install_tls_provider;
use stream::Streams;
use texts::restart_limit_text;

/// How long a child may take to exit by itself after its stdin is closed.
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How long to wait for the tree after it is killed.
const KILL_GRACE: Duration = Duration::from_secs(1);
/// How long a server has to take the news of changed roots, the wait for its connection included.
const ROOTS_NOTICE_LIMIT: Duration = Duration::from_secs(5);
/// How long a start waits for the lists of resources and prompts, which may take longer.
const LISTS_WAIT: Duration = Duration::from_secs(10);
/// Upper bound of the pages of a list.
pub(crate) const MAX_LIST_PAGES: usize = 100;
/// Restarts of one server after crashes, per session; then it stays down.
pub const MAX_RESTARTS: usize = 3;

/// What every server of a session shares.
pub(crate) struct StartContext {
    pub(crate) project_root: PathBuf,
    pub(crate) env: Arc<dyn EnvSource + Send + Sync>,
    pub(crate) proxy: Arc<ProxyChoice>,
    /// [`crate::McpStartOptions::renewals`].
    pub(crate) renewals: Renewals,
    /// [`crate::McpStartOptions::trusted_files`].
    pub(crate) trusted_files: FilePins,
    /// [`crate::McpStartOptions::sandbox`].
    pub(crate) sandbox: Arc<CommandSandbox>,
    /// [`crate::McpStartOptions::hidden_env`].
    pub(crate) hidden_env: Vec<String>,
    /// `None` in a project that is not trusted: no server gets roots.
    pub(crate) roots: Option<Arc<Roots>>,
    /// Where the sign-ins to servers lie; `None`: none are used.
    pub(crate) records: Option<Records>,
    /// Where the tools go; the manager has them.
    pub(crate) tools: WeakSharedTools,
    /// [`crate::McpManager::offers_changes`].
    pub(crate) changes: watch::Sender<()>,
}

/// A started child process; on drop the whole tree is killed (process group / job object).
pub(crate) struct ChildGuard {
    pub(crate) child: Box<dyn ChildWrapper>,
}

impl ChildGuard {
    /// Lets the child exit by itself for a moment (its stdin is closed by then), then kills
    /// whatever is left of its tree.
    async fn stop(mut self) {
        let _ = tokio::time::timeout(EXIT_GRACE, self.child.wait()).await;
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(KILL_GRACE, self.child.wait()).await;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        // Group / job: also the processes the server started. Harmless if all are gone.
        let _ = self.child.start_kill();
    }
}

/// The child process of a stdio server, kept apart from the connection so that
/// [`Server::kill_now`] reaches it even while a restart holds the connection lock.
#[derive(Default)]
struct ChildSlot {
    guard: Option<ChildGuard>,
    /// Set by [`Server::kill_now`]: a child started afterwards is killed at once.
    killed: bool,
}

/// A running connection.
pub(crate) struct Live {
    service: RunningService<RoleClient, Client>,
    /// Tells it from the connections before and after it.
    id: usize,
    /// It was made with the stored sign-in.
    signed_in: bool,
    streams: Streams,
}

impl Live {
    pub(crate) fn peer(&self) -> Peer<RoleClient> {
        self.service.peer().clone()
    }

    fn is_closed(&self) -> bool {
        self.service.peer().is_transport_closed()
    }

    async fn stop(self) {
        let Self { mut service, .. } = self;
        // Closing the service closes the transport: stdin of the child, or the HTTP session.
        let _ = tokio::time::timeout(EXIT_GRACE, service.close()).await;
    }
}

/// The state shown by `status()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerState {
    /// `enabled = false`.
    Disabled,
    /// Defined in the project file of an untrusted project: not started.
    Untrusted,
    /// Defined in the project file of a project listed in `trusted_projects` whose settings
    /// file changed since the trust: not started.
    TrustChanged,
    Running,
    /// The server (its name) wants the user to sign in, and nobody has or the sign-in is over.
    NeedsSignIn(String),
    /// Its connection was closed for a new one, which was given up; the next call or `/mcp` connects.
    Disconnected,
    /// Did not start (or could not be restarted); the text names no secret.
    Failed(String),
    /// The process exited or the connection closed; the next call restarts it (at most
    /// [`MAX_RESTARTS`] times per session, then the state is `Failed`).
    Crashed,
    /// After `shutdown()`.
    Stopped,
}

impl McpServerState {
    /// A short Russian description for status lines.
    pub fn describe(&self) -> String {
        match self {
            Self::Disabled => text::STATE_DISABLED.to_owned(),
            Self::Untrusted => text::STATE_UNTRUSTED.to_owned(),
            Self::TrustChanged => text::STATE_TRUST_CHANGED.to_owned(),
            Self::Running => text::STATE_RUNNING.to_owned(),
            Self::NeedsSignIn(server) => text::needs_sign_in(server),
            Self::Disconnected => text::STATE_DISCONNECTED.to_owned(),
            Self::Failed(error) => format!("{}: {error}", text::STATE_FAILED),
            Self::Crashed => text::STATE_CRASHED.to_owned(),
            Self::Stopped => text::STATE_STOPPED.to_owned(),
        }
    }
}

enum Conn {
    /// Never started (disabled, untrusted, or a failed stdio start), or waiting for a sign-in.
    Idle,
    /// An HTTP connection attempt failed, a new sign-in is available or the stream of events was lost.
    /// The next call or `/mcp` connects until the server accepts or refuses the sign-in.
    Due {
        /// It will be made with the stored sign-in.
        signed_in: bool,
    },
    Live(Live),
    /// Crashed; `restart_left` is whether the next call may restart it.
    Down {
        restart_left: bool,
    },
    Stopped,
}

/// One configured server.
pub(crate) struct Server {
    pub(crate) config: McpServerConfig,
    context: Arc<StartContext>,
    /// Our side of its connections, with the roots if this server gets them.
    client: Client,
    conn: Mutex<Conn>,
    /// Each retired connection listens from the time it was replaced until logout or shutdown.
    stop_retired: watch::Sender<()>,
    child: StdMutex<ChildSlot>,
    /// The stderr of the last child started, until a failed start takes it.
    stderr: StdMutex<Option<Stderr>>,
    /// Restarts so far (each attempt counts, also a failed one).
    restarts: AtomicUsize,
    /// Connections so far, for [`Live::id`].
    connections: AtomicUsize,
    sign_in_tried: StdMutex<remote::SignInAttempt>,
    /// Disabled before starting a command where the user cannot enter `/mcp`.
    retry_hint: AtomicBool,
    /// How the refreshes of its token end.
    renewal: Renewal,
    state: StdMutex<McpServerState>,
    /// Its resources and prompts as of the last connection.
    pub(crate) offered: watch::Sender<Arc<Offered>>,
    pid: StdMutex<Option<u32>>,
    /// Values of `${VAR}` references, whole expanded `env` / header values and the tokens of a
    /// sign-in, removed from every error text.
    secrets: Secrets,
}

impl Server {
    pub(crate) fn new(config: McpServerConfig, context: Arc<StartContext>) -> Self {
        let local = roots::is_local(&config.transport, context.env.as_ref());
        let sandboxed = config.transport.is_sandboxed();
        let client = Client {
            roots: context.roots.clone().filter(|_| local),
            sandbox: sandboxed.then(|| Arc::clone(&context.sandbox)),
        };
        let renewal = Renewal::among(context.renewals.clone());
        Self {
            config,
            context,
            client,
            conn: Mutex::new(Conn::Idle),
            stop_retired: watch::Sender::default(),
            child: StdMutex::new(ChildSlot::default()),
            stderr: StdMutex::new(None),
            restarts: AtomicUsize::new(0),
            connections: AtomicUsize::new(0),
            sign_in_tried: StdMutex::default(),
            retry_hint: AtomicBool::new(true),
            renewal,
            state: StdMutex::new(McpServerState::Stopped),
            offered: watch::Sender::default(),
            pid: StdMutex::new(None),
            secrets: Secrets::default(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        self.config.name.as_str()
    }

    pub(crate) fn state(&self) -> McpServerState {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn set_state(&self, state: McpServerState) {
        let waited = self.wants_sign_in();
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
        if self.wants_sign_in() != waited {
            self.offers_changed();
        }
    }

    /// The front ends that follow the offers look at them again.
    pub(crate) fn offers_changed(&self) {
        self.context.changes.send_replace(());
    }

    /// Its settings or the trust in the project do not let it start.
    pub(crate) fn held_back(&self) -> bool {
        matches!(
            self.state(),
            McpServerState::Disabled | McpServerState::Untrusted | McpServerState::TrustChanged
        )
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        *self.pid.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers the value of every `${VAR}` of `template` and the whole `value`.
    fn remember_secrets(&self, template: &EnvTemplate, value: &SecretValue) {
        let env = self.context.env.as_ref();
        let mut values: Vec<String> = template
            .references()
            .into_iter()
            .filter_map(|name| env.var(name))
            .collect();
        values.push(value.expose().to_owned());
        self.secrets.remember(values);
    }

    /// Keeps the guard of a just started child; refuses (and kills it) after `kill_now`.
    fn keep_child(&self, guard: ChildGuard) -> Result<(), String> {
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.killed {
            drop(guard);
            return Err(text::KILLED.to_owned());
        }
        // An older child (crashed) is killed with its tree when its guard is dropped.
        slot.guard = Some(guard);
        Ok(())
    }

    /// Kills the current child's tree, if any, without waiting.
    fn kill_child(&self) {
        let guard = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .guard
            .take();
        drop(guard);
    }

    fn stderr_slot(&self) -> MutexGuard<'_, Option<Stderr>> {
        self.stderr.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The last lines the child of a failed start wrote to stderr, for the screen; the child is
    /// killed by then.
    async fn stderr_tail(&self) -> String {
        let taken = self.stderr_slot().take();
        let Some(stderr) = taken else {
            return String::new();
        };
        let (written, cut) = stderr.end().await;
        let masked = self.redact(&written);
        stderr::shown(&masked, cut, &self.secrets.list())
    }

    /// Starts the server within its startup timeout, offers its tools and reads the lists of its
    /// resources and prompts, which has a time of its own; after [`LISTS_WAIT`] it goes on by itself. The
    /// warnings are about the tools, resources and prompts left out.
    pub(crate) async fn start(self: &Arc<Self>) -> Result<Vec<String>, String> {
        let conn = self.conn.lock().await;
        self.start_on(conn).await
    }

    /// The new connection is there: its tools take the place of the ones before; the warnings about them.
    /// Its resources and prompts are read on a task of their own ([`Self::start_lists`]): a time of its own
    /// bounds it, and it ends with the connection.
    fn went_live(
        self: &Arc<Self>,
        conn: &mut Conn,
        live: Live,
        remote: &List<rmcp::model::Tool>,
    ) -> (Vec<String>, JoinHandle<Vec<String>>) {
        // Before the state: nobody takes a list that is still to come for an empty one.
        let lists = self.start_lists(live.peer(), live.id, remote);
        *conn = Conn::Live(live);
        self.set_state(McpServerState::Running);
        let (tools, warnings) = crate::offer(self, &remote.items);
        if let Some(shared) = self.context.tools.upgrade() {
            shared.replace(self.name(), tools);
        }
        (warnings, lists)
    }

    /// [`Self::start`] on the connection `conn`. Once it is live it can be used while the lists load.
    async fn start_on(
        self: &Arc<Self>,
        mut conn: tokio::sync::MutexGuard<'_, Conn>,
    ) -> Result<Vec<String>, String> {
        let result = match self.attempt(&mut conn).await {
            Ok((live, tools)) => {
                // Whoever gives this up has a working server, and its lists come all the same.
                let (warnings, lists) = self.went_live(&mut conn, live, &tools);
                drop(conn);
                return self.with_lists(warnings, lists).await;
            }
            Err(error) if error.sign_in => {
                self.sign_in_needed(&mut conn);
                return Err(text::needs_sign_in(self.name()));
            }
            Err(error) if matches!(self.config.transport, McpTransport::Http { .. }) => {
                return Err(self.connect_later(&mut conn, &error, text::connect_again));
            }
            Err(error) => error.screen,
        };
        // The child of a start that failed or timed out is not left running.
        self.kill_child();
        let mut error = self.clean(&result);
        // Its own stderr names such a path at best, not the setting that opens it.
        for line in launch::hidden_args(self, &self.context.sandbox) {
            error.push_str("\n  ");
            error.push_str(&line);
        }
        error.push_str(&self.stderr_tail().await);
        self.set_state(McpServerState::Failed(error.clone()));
        Err(error)
    }

    /// The connection to call on, with its [`Live::id`]: the live one, a restart after a crash (at most
    /// [`MAX_RESTARTS`] per session), or a new one when somebody has signed in meanwhile or the one before
    /// has lost its stream of events. None when
    /// somebody has signed out. The error is `(model, screen)`: the call's result and its display.
    pub(crate) async fn peer(
        self: &Arc<Self>,
    ) -> Result<(Peer<RoleClient>, usize), (String, String)> {
        let mut conn = self.conn.lock().await;
        if self.signed_out_elsewhere(&mut conn) {
            return Err(self.down_texts());
        }
        if let Conn::Live(live) = &*conn {
            if live.is_closed() {
                self.mark_down(&mut conn);
            } else if live.streams.are_lost() {
                let signed_in = live.signed_in;
                self.retire(&mut conn, signed_in);
            } else {
                return Ok((live.peer(), live.id));
            }
        }
        match &*conn {
            Conn::Down { restart_left: true } => {
                self.restarts.fetch_add(1, Ordering::Relaxed);
            }
            Conn::Due { .. } => {}
            Conn::Idle if self.has_new_sign_in() => drop(self.connection_due(&mut conn, true)),
            _ => return Err(self.down_texts()),
        }
        match self.attempt(&mut conn).await {
            Ok((live, tools)) => {
                let (peer, id) = (live.peer(), live.id);
                // The call does not wait for the lists; `/mcp` shows what is wrong with them.
                drop(self.went_live(&mut conn, live, &tools));
                Ok((peer, id))
            }
            Err(error) if error.sign_in => {
                self.sign_in_needed(&mut conn);
                Err((error.model, error.screen))
            }
            Err(error) if error.not_renewed => {
                self.connect_later(&mut conn, &error, text::connect_again);
                Err(self.not_renewed_texts(error))
            }
            Err(error) if matches!(self.config.transport, McpTransport::Http { .. }) => {
                Err(self.reconnect_failed(&mut conn, &error))
            }
            Err(error) => Err(self
                .stdio_restart_failed(&mut conn, &error.screen, &error.model)
                .await),
        }
    }

    /// Marks the server failed with `state_error` and returns the call's result with
    /// `model_error` and its display with `state_error`: `(model, screen)`.
    async fn stdio_restart_failed(
        &self,
        conn: &mut Conn,
        state_error: &str,
        model_error: &str,
    ) -> (String, String) {
        *conn = Conn::Down {
            restart_left: false,
        };
        self.kill_child();
        let state_error = self.clean(state_error);
        // Before the wait: an interrupted call drops it, and the server stays down all the same.
        self.set_state(McpServerState::Failed(state_error.clone()));
        let state_error = state_error + &self.stderr_tail().await;
        self.set_state(McpServerState::Failed(state_error.clone()));
        let model = format!(
            "{} {}: {}: {}",
            model_text::SERVER,
            self.name(),
            model_text::RESTART_FAILED,
            self.clean(model_error)
        );
        let screen = format!(
            "{} {}: {}: {state_error}",
            text::SERVER,
            self.name(),
            text::RESTART_FAILED
        );
        (model, screen)
    }

    /// Tells a running server that gets roots that they changed; it asks for them again. A server
    /// that does not know the notification ignores it. One that is down, busy restarting or too
    /// slow to take it gets the present roots when it asks for them or is restarted.
    pub(crate) async fn roots_changed(&self) {
        if self.client.roots.is_none() {
            return;
        }
        let tell = async {
            let peer = match &*self.conn.lock().await {
                Conn::Live(live) => live.peer(),
                _ => return,
            };
            let _ = peer.notify_roots_list_changed().await;
        };
        let _ = tokio::time::timeout(ROOTS_NOTICE_LIMIT, tell).await;
    }

    fn mark_down(&self, conn: &mut Conn) {
        let restart_left = !self.restarts_used_up();
        let old = std::mem::replace(conn, Conn::Down { restart_left });
        drop(old);
        // The tree may still be running (a crashed child of a launcher): kill it now.
        self.kill_child();
        if restart_left {
            self.set_state(McpServerState::Crashed);
        } else {
            self.set_state(McpServerState::Failed(restart_limit_text()));
        }
    }

    fn restarts_used_up(&self) -> bool {
        self.restarts.load(Ordering::Relaxed) >= MAX_RESTARTS
    }

    /// Closes the connection and stops the child's tree. A renewal of the sign-in goes on without them
    /// ([`Renewals`]).
    pub(crate) async fn shutdown(&self) {
        let old = std::mem::replace(&mut *self.conn.lock().await, Conn::Stopped);
        self.stop_retired.send_replace(());
        if let Conn::Live(live) = old {
            live.stop().await;
        }
        let child = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .guard
            .take();
        if let Some(child) = child {
            child.stop().await;
        }
        if matches!(
            self.state(),
            McpServerState::Running | McpServerState::Crashed | McpServerState::Disconnected
        ) {
            self.set_state(McpServerState::Stopped);
        }
    }

    /// Kills the child's tree without waiting (for `Drop` and a second Ctrl+C), also while a
    /// restart holds the connection lock; a child that restart starts later is killed at once.
    pub(crate) fn kill_now(&self) {
        self.stop_retired.send_replace(());
        {
            let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
            slot.killed = true;
            drop(slot.guard.take());
        }
        if let Ok(mut conn) = self.conn.try_lock() {
            *conn = Conn::Stopped;
        }
    }

    /// What the servers in the sandbox did to git repositories since this was last asked (Linux, Windows;
    /// [`naparnik_core::sandbox::bwrap::repo_watch`]); asked after every call of such a server.
    /// The watch itself lasts as long as the manager ([`crate::McpManager`]).
    pub(crate) fn sandbox_notice(&self) -> Option<SandboxNotice> {
        if !self.config.transport.is_sandboxed() {
            return None;
        }
        self.context.sandbox.command_starts().finish()
    }

    /// The variables of a stdio server with their values.
    fn expand_env(
        &self,
        env: &BTreeMap<String, EnvTemplate>,
    ) -> Result<Vec<(String, SecretValue)>, String> {
        let mut expanded = Vec::with_capacity(env.len());
        for (name, template) in env {
            let value = template
                .expand(self.context.env.as_ref())
                .map_err(|e| e.to_string())?;
            self.remember_secrets(template, &value);
            expanded.push((name.clone(), value));
        }
        Ok(expanded)
    }

    /// `over`: when the startup timeout is.
    async fn connect(
        &self,
        over: tokio::time::Instant,
    ) -> Result<(Live, List<rmcp::model::Tool>), Problem> {
        // Of the child before: a start that fails before a new one must not show it.
        *self.stderr_slot() = None;
        let live = match &self.config.transport {
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
                sandbox,
            } => {
                let expanded = self.expand_env(env)?;
                self.secrets
                    .remember(stderr::proxy_secrets(self.context.env.as_ref()));
                let cwd = match cwd {
                    Some(dir) => self.context.project_root.join(dir),
                    None => self.context.project_root.clone(),
                };
                let sandbox = sandbox.then_some(self.context.as_ref());
                let start =
                    launch::command_to_start(command, args, &expanded, &cwd, sandbox).await?;
                // Last: preparing the sandbox walks the project, which takes seconds in a big one.
                launch::check_files(self, &self.context)?;
                let (child, stdout, stdin, stderr) = launch::spawn(&start)
                    .map_err(|e| format!("{} {command}: {e}", text::SPAWN_FAILED))?;
                *self.stderr_slot() = Some(stderr);
                *self.pid.lock().unwrap_or_else(PoisonError::into_inner) = child.child.id();
                // From here `kill_now` reaches the child; if the start fails or times out, the
                // caller kills it.
                self.keep_child(child)?;
                let service = self
                    .client
                    .clone()
                    .serve((stdout, stdin))
                    .await
                    .map_err(|e| format!("{}: {}", text::CONNECT_FAILED, self.said(&e)))?;
                self.live(service, false, Streams::default())
            }
            McpTransport::Http { url, headers, .. } => return self.http(url, headers, over).await,
        };
        let tools = self.read_tools(live.service.peer(), over).await?;
        Ok((live, tools))
    }

    fn live(
        &self,
        service: RunningService<RoleClient, Client>,
        signed_in: bool,
        streams: Streams,
    ) -> Live {
        let id = self.connections.fetch_add(1, Ordering::Relaxed);
        Live {
            service,
            id,
            signed_in,
            streams,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use naparnik_core::config::{McpServerName, McpSource};

    fn context(env: &HashMap<String, String>) -> Arc<StartContext> {
        Arc::new(StartContext {
            project_root: PathBuf::from("."),
            env: Arc::new(env.clone()),
            trusted_files: FilePins::new(),
            sandbox: Arc::new(CommandSandbox::off()),
            hidden_env: Vec::new(),
            proxy: Arc::default(),
            renewals: Renewals::default(),
            roots: None,
            records: None,
            tools: WeakSharedTools::default(),
            changes: watch::Sender::default(),
        })
    }

    /// Roots are the user's paths: a server on another computer is not told of the capability.
    #[test]
    fn only_a_local_server_of_a_trusted_project_declares_roots() {
        let declares = |url: &str, trusted: bool| {
            let config = McpServerConfig {
                name: McpServerName::try_from("s".to_owned()).unwrap(),
                source: McpSource::User,
                transport: McpTransport::Http {
                    url: url.to_owned(),
                    headers: BTreeMap::new(),
                    oauth_client_id: None,
                },
                enabled: true,
                startup_timeout: Duration::from_secs(1),
                tool_timeout: Duration::from_secs(1),
                tools_allow: None,
                tools_deny: Vec::new(),
            };
            let mut shared = context(&HashMap::new());
            Arc::get_mut(&mut shared).unwrap().roots =
                trusted.then(|| Arc::new(Roots::new(PathBuf::from("."))));
            let client = Server::new(config, shared).client;
            rmcp::ClientHandler::get_info(&client)
                .capabilities
                .roots
                .is_some()
        };
        assert!(declares("http://127.0.0.1:1/mcp", true));
        assert!(!declares("https://example.com/mcp", true));
        assert!(!declares("http://127.0.0.1:1/mcp", false));
    }

    fn http_server(env: &HashMap<String, String>) -> Server {
        let config = McpServerConfig {
            name: McpServerName::try_from("s".to_owned()).unwrap(),
            source: McpSource::User,
            transport: McpTransport::Http {
                url: "http://127.0.0.1:1/mcp".to_owned(),
                headers: BTreeMap::new(),
                oauth_client_id: None,
            },
            enabled: true,
            startup_timeout: Duration::from_secs(1),
            tool_timeout: Duration::from_secs(1),
            tools_allow: None,
            tools_deny: Vec::new(),
        };
        Server::new(config, context(env))
    }

    /// An inline connection made the chain of futures for `/mcp login` overflow the Windows stack.
    #[test]
    fn attempt_does_not_embed_the_connection_future() {
        use std::mem::size_of_val;

        let server = http_server(&HashMap::new());
        let mut conn = Conn::Idle;
        let attempt = size_of_val(&server.attempt(&mut conn));
        let connect = size_of_val(&server.connect(tokio::time::Instant::now()));
        assert!(
            attempt < connect,
            "attempt = {attempt}, connect = {connect}"
        );
    }

    #[test]
    fn error_texts_lose_expanded_secrets() {
        let env: HashMap<String, String> = HashMap::from([("T".to_owned(), "tok-9".to_owned())]);
        let server = http_server(&env);
        let template = EnvTemplate::new("Bearer ${T}");
        let value = template.expand(&env).unwrap();
        server.remember_secrets(&template, &value);
        assert_eq!(
            server.redact("401 for header Bearer tok-9"),
            "401 for header ***"
        );
    }

    /// Each referenced variable's value is masked on its own (a server that echoes only the
    /// token of `Bearer ${T}`); a value shorter than 6 characters is not masked at all.
    #[tokio::test]
    async fn each_variable_value_is_masked_and_short_ones_are_not() {
        let headers = BTreeMap::from([
            ("Authorization".to_owned(), EnvTemplate::new("Bearer ${T}")),
            ("X-Count".to_owned(), EnvTemplate::new("${ONE}")),
        ]);
        let config = McpServerConfig {
            name: McpServerName::try_from("s".to_owned()).unwrap(),
            source: McpSource::User,
            transport: McpTransport::Http {
                url: "http://127.0.0.1:1/mcp".to_owned(),
                headers,
                oauth_client_id: None,
            },
            enabled: true,
            startup_timeout: Duration::from_secs(5),
            tool_timeout: Duration::from_secs(1),
            tools_allow: None,
            tools_deny: Vec::new(),
        };
        let env: HashMap<String, String> = HashMap::from([
            ("T".to_owned(), "tok-123456".to_owned()),
            ("ONE".to_owned(), "1".to_owned()),
        ]);
        let server = Arc::new(Server::new(config, context(&env)));
        assert!(server.start().await.is_err());
        assert_eq!(
            server.redact("got tok-123456 for 1 item"),
            "got *** for 1 item"
        );
    }
}
