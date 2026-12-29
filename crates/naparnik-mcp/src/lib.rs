//! MCP client: the servers of `[mcp_servers.<name>]` (child processes over stdio, or streamable
//! HTTP endpoints) and their tools as client tools named `mcp__<server>__<tool>`.
//!
//! [`McpManager::start`] starts every enabled server in parallel, each bounded by its
//! `startup_timeout`. A server of the project file starts only in a trusted project. A server that
//! fails to start gives one warning and no tools. A server offers at most
//! [`MAX_TOOLS_PER_SERVER`] tools, each with at most [`MAX_SCHEMA_CHARS`] characters of schema;
//! the rest, and tools whose names collide after sanitizing, are dropped with one warning each.
//! [`McpManager::shared_tools`] gives the tools to register, which a server replaces as a whole each
//! time it is connected;
//! [`McpManager::status`] the lines for `naparnik mcp list`, `/mcp` and `doctor`;
//! [`McpManager::shutdown`] (and `Drop`) stop the children with their process trees.
//!
//! Every MCP tool has [`naparnik_core::protocol::Risk::Network`]: asked in `ask` and `auto-edit`,
//! denied in `plan`, allowed in `full-auto` (the server's `readOnlyHint` is not trusted).
//!
//! Before every start of a stdio server, restarts included (`launch.rs`): a server of the project
//! file starts only while the project files its command names are the trusted ones, a server with
//! `sandbox = true` only in the sandbox ([`McpStartOptions::sandbox`]).
//!
//! In a trusted project a server on this computer also gets the MCP roots (`roots.rs`): the
//! project and the directories of `/add-dir` ([`McpManager::set_added_dirs`]).
//!
//! Resources and prompts of the servers (`offers.rs`, listed by `lists.rs`): [`McpManager::offers`]
//! gives them to the engine and the front ends, and one tool reads the resources for the model
//! ([`naparnik_core::tool::MCP_RESOURCE_TOOL`]).
//!
//! An HTTP server that wants the user to sign in is [`McpServerState::NeedsSignIn`] until
//! [`McpManager::sign_in`] (`oauth`); [`McpManager::prepare`] takes the directory of the sign-ins.

mod command;
mod launch;
mod line;
mod lists;
mod model_text;
mod oauth;
mod offers;
mod prompt;
mod request;
mod resource;
mod roots;
mod secrets;
mod server;
mod sign_in;
mod stderr;
mod text;
mod tool;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use naparnik_core::config::{EnvSource, FilePins, McpServerConfig, McpServers, McpSource};
use naparnik_core::proxy::ProxyChoice;
use naparnik_core::sandbox::{BackgroundWatch, CommandSandbox, CommandWatch};
use naparnik_core::tool::{SharedTools, Tool, shortened_names};

pub use lists::{MAX_ARGUMENTS, MAX_PROMPTS, MAX_RESOURCES, MAX_TEMPLATES};
use oauth::Records;
pub use oauth::Renewals;
pub use offers::{Resource, ServerResources};
use resource::ResourceTool;
use roots::Roots;
pub use server::{MAX_RESTARTS, McpServerState};
use server::{Server, StartContext};
use sign_in::Turns;
pub use sign_in::{SignInError, SignedIn, SignedOut};
use tokio::sync::watch;
use tool::has_usable_schema;
pub use tool::{
    MAX_DESCRIPTION_CHARS, McpTool, TOOL_PREFIX, cut_description, definition_chars, tool_name,
};

/// Total size of all MCP tool definitions above which `doctor`, `/mcp` and the session start
/// warn.
pub const DEFINITIONS_WARN_CHARS: usize = 20_000;
/// Tools offered from one server at most; the rest are dropped with a warning.
pub const MAX_TOOLS_PER_SERVER: usize = 100;
/// Characters of one tool's schema JSON at most; a bigger tool is dropped with a warning.
pub const MAX_SCHEMA_CHARS: usize = 20_000;
/// Longest list of dropped duplicate names in a warning, in characters.
const MAX_NAMES_CHARS: usize = 300;

/// The host marks each local command until its child guard is dropped.
pub type MarkCommand = fn() -> Box<dyn Send + Sync>;

type SessionMarker = dyn Fn() -> Box<dyn Send + Sync> + Send + Sync;

/// What starting the servers needs besides their settings.
pub struct McpStartOptions {
    /// Relative `cwd` of a server is resolved against it; the default `cwd` of a child.
    pub project_root: PathBuf,
    /// Project-file servers start only when this is `true`, and only then any server gets roots.
    pub project_trusted: bool,
    /// The project is in `trusted_projects`, but its settings file changed since the trust
    /// (`LoadedConfig::trust_change`): its servers are [`McpServerState::TrustChanged`].
    pub trust_changed: bool,
    /// Where `${VAR}` references are looked up (the process environment in the program).
    pub env: Arc<dyn EnvSource + Send + Sync>,
    /// The project files that the project's commands name, as they were trusted
    /// (`LoadedConfig::trusted_files`).
    pub trusted_files: FilePins,
    /// Where servers with `sandbox = true` run. The manager is its only user and closes it: the
    /// servers outlive a session that `/resume` replaces, and with it the sandbox of its commands.
    pub sandbox: Arc<CommandSandbox>,
    /// The variables of this process that [`Self::sandbox`] hides from its processes.
    pub hidden_env: Vec<String>,
    /// The proxy of the servers over HTTP.
    pub proxy: Arc<ProxyChoice>,
    /// Where the renewals of the sign-ins count. Neither [`McpManager::shutdown`] nor `Drop` waits for them:
    /// the end of the program does.
    pub renewals: Renewals,
}

/// The lists of a server that are still being read: their counts are those of the connection before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reading {
    pub resources: bool,
    pub prompts: bool,
}

/// One server for `naparnik mcp list`, `/mcp` and `doctor`. No secret in any field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerStatus {
    pub name: String,
    pub source: McpSource,
    /// `stdio` or `http`.
    pub transport: &'static str,
    /// Whether it runs in the sandbox, in words (`McpTransport::sandbox_label`).
    pub sandbox: Option<&'static str>,
    /// The variables of our environment it gets, by name (`McpTransport::variables_label`).
    pub variables: Option<String>,
    pub state: McpServerState,
    /// Tools offered to the model (after `tools_allow` / `tools_deny`).
    pub tool_count: usize,
    /// Resources and templates of addresses taken from it; `more_resources`: it has others too.
    pub resource_count: usize,
    pub more_resources: bool,
    /// Prompts offered as commands; `more_prompts`: it has others too.
    pub prompt_count: usize,
    pub more_prompts: bool,
    pub reading: Reading,
    /// What the user should know about these lists as they were last read: cut, incomplete, a prompt
    /// left out.
    pub notes: Vec<String>,
    /// Characters of those tool definitions ([`definition_chars`]).
    pub definition_chars: usize,
    /// Those of its tools whose names are too long for the API: the name and the one the model gets.
    pub shortened: Vec<(String, String)>,
    /// Process id of the child (stdio servers that started).
    pub pid: Option<u32>,
}

/// The MCP servers of a session.
pub struct McpManager {
    servers: Vec<Arc<Server>>,
    /// Replaced by each server when it has said what it offers: at the start, after a restart and
    /// after a sign-in.
    tools: SharedTools,
    /// [`Self::offers_changes`].
    changes: watch::Sender<()>,
    turns: Turns,
    warnings: Vec<String>,
    sandbox: Arc<CommandSandbox>,
    /// The roots its local servers are given; `None` in a project that is not trusted.
    roots: Option<Arc<Roots>>,
    /// The sandbox knows of its servers as of a command in the background, from before the first
    /// one starts: what appears meanwhile may be the user's work, so it is only reported
    /// ([`Server::sandbox_notice`]). In this order: the command ends first.
    _watch: Option<(CommandWatch, BackgroundWatch)>,
}

/// The end of a start ([`Server::start`]), with the place of the server in the list.
type Started = (usize, Result<Vec<String>, String>);

/// Why the server of `config` must not start, if so.
fn held_back(config: &McpServerConfig, options: &McpStartOptions) -> Option<McpServerState> {
    if !config.enabled {
        return Some(McpServerState::Disabled);
    }
    if config.source == McpSource::User || options.project_trusted {
        return None;
    }
    Some(if options.trust_changed {
        McpServerState::TrustChanged
    } else {
        McpServerState::Untrusted
    })
}

/// Starts those of `servers` that may start, in parallel; the results in the order of the list.
async fn start_all(servers: &[Arc<Server>]) -> Vec<Started> {
    let mut starts = tokio::task::JoinSet::new();
    for (index, server) in servers.iter().enumerate() {
        if server.held_back() {
            continue;
        }
        let server = Arc::clone(server);
        starts.spawn(async move { (index, server.start().await) });
    }
    let mut listed = Vec::new();
    while let Some(joined) = starts.join_next().await {
        listed.extend(joined.ok());
    }
    listed.sort_by_key(|(index, _)| *index);
    listed
}

/// The tools of `server` that are allowed and within the limits; one warning for those over the limits
/// and one for names that are taken. (Another server has other names: its own name is in them.)
fn offer(
    server: &Arc<Server>,
    remote_tools: &[rmcp::model::Tool],
) -> (Vec<Arc<dyn Tool>>, Vec<String>) {
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let mut accepted = HashSet::new();
    let mut warnings = Vec::new();
    let mut over_limits = 0;
    let mut duplicates: Vec<&str> = Vec::new();
    for remote in remote_tools
        .iter()
        .filter(|t| server.config.tool_enabled(&t.name))
    {
        let name = tool_name(server.name(), &remote.name);
        if !has_usable_schema(remote) {
            over_limits += 1;
        } else if accepted.contains(&name) {
            duplicates.push(&remote.name);
        } else if tools.len() >= MAX_TOOLS_PER_SERVER {
            over_limits += 1;
        } else {
            accepted.insert(name);
            tools.push(Arc::new(McpTool::new(Arc::clone(server), remote)));
        }
    }
    if over_limits > 0 {
        warnings.push(format!(
            "{} {over_limits} ({} {MAX_TOOLS_PER_SERVER} {} {MAX_SCHEMA_CHARS} {})",
            text::TOOLS_DROPPED,
            text::TOOLS_LIMIT,
            text::TOOLS_LIMIT_AND,
            text::TOOLS_LIMIT_END
        ));
    }
    if !duplicates.is_empty() {
        warnings.push(server.clean(&format!(
            "{}: {}",
            text::DUPLICATES_DROPPED,
            names_list(&duplicates)
        )));
    }
    let at_start = warnings
        .iter()
        .map(|note| format!("{} {}: {note}", text::SERVER, server.name()))
        .collect();
    server.offered.send_modify(|now| {
        Arc::make_mut(now).tool_warnings = warnings;
    });
    (tools, at_start)
}

impl McpManager {
    /// [`Self::prepare`] and [`Self::start_servers`], without sign-ins.
    pub async fn start(servers: &McpServers, options: McpStartOptions) -> Self {
        let mut manager = Self::prepare(servers, options, None);
        manager.start_servers().await;
        manager
    }

    /// The servers, none of them started. `sign_ins`: the directory of the stored sign-ins; without it
    /// none is used, and nobody can sign in.
    pub fn prepare(
        servers: &McpServers,
        options: McpStartOptions,
        sign_ins: Option<PathBuf>,
    ) -> Self {
        Self::prepare_with_marker(servers, options, sign_ins, || Box::new(()))
    }

    /// Like [`Self::prepare`], with the host's command guard for each stdio start or restart.
    pub fn prepare_with_marker(
        servers: &McpServers,
        options: McpStartOptions,
        sign_ins: Option<PathBuf>,
        mark: impl Fn() -> Box<dyn Send + Sync> + Send + Sync + 'static,
    ) -> Self {
        let sandbox = Arc::clone(&options.sandbox);
        let watch = sandbox
            .is_active()
            .then(|| (sandbox.command_starts(), sandbox.background_starts()));
        let project = || Arc::new(Roots::new(options.project_root.clone()));
        let roots = options.project_trusted.then(project);
        let records = sign_ins.map(Records::new);
        let tools = SharedTools::default();
        let changes = watch::Sender::default();
        let servers = not_started(
            servers,
            options,
            roots.clone(),
            records,
            &tools,
            &changes,
            Box::new(mark),
        );
        // Under a name no server has: it belongs to them all.
        tools.replace("", vec![Arc::new(ResourceTool::new(servers.clone()))]);
        Self {
            servers,
            tools,
            changes,
            turns: Turns::default(),
            warnings: Vec::new(),
            sandbox,
            roots,
            _watch: watch,
        }
    }

    /// Starts the enabled servers in parallel; returns when each has started or failed (at most the
    /// longest `startup_timeout`) and has listed its resources and prompts, up to 10 s more: longer lists
    /// are read in the background ([`Self::lists_read`]). Never fails: problems become
    /// [`McpManager::warnings`].
    pub async fn start_servers(&mut self) {
        let mut warnings = Vec::new();
        for (index, result) in start_all(&self.servers).await {
            let Some(server) = self.servers.get(index) else {
                continue;
            };
            match result {
                Ok(left_out) => {
                    // The error of one that failed has these lines already.
                    for line in launch::hidden_args(server, &self.sandbox) {
                        warnings.push(format!("{} {}: {line}", text::SERVER, server.name()));
                    }
                    warnings.extend(left_out);
                }
                Err(error) => warnings.push(start_failed(server, &error)),
            }
        }
        self.warnings = warnings;
    }

    /// The directories added to the project (`/add-dir`), replacing the earlier ones. Running
    /// servers that have the roots are told when the list changes, all at once: a hanging one
    /// holds up neither the others nor, for more than a few seconds, the caller.
    pub async fn set_added_dirs(&self, dirs: &[PathBuf]) {
        let Some(roots) = &self.roots else {
            return;
        };
        if roots.set_added(dirs) {
            let mut notices = tokio::task::JoinSet::new();
            for server in &self.servers {
                let server = Arc::clone(server);
                notices.spawn(async move { server.roots_changed().await });
            }
            while notices.join_next().await.is_some() {}
        }
    }

    /// The tools offered now: the one that reads resources, if a server has some, and
    /// `mcp__<server>__<tool>` in server-name order.
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        self.tools.list()
    }

    /// [`Self::tools`] as they change, for the registry of a session
    /// ([`naparnik_core::tool::ToolRegistry::share`]).
    pub fn shared_tools(&self) -> SharedTools {
        self.tools.clone()
    }

    /// One line per server that failed to start and per path in `args` that its sandbox hides (no
    /// secrets).
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// All configured servers, in name order.
    pub fn status(&self) -> Vec<McpServerStatus> {
        // As in the session: a short name starts with `mcp__`, so no other tool can have it.
        let names: Vec<String> = self.tools().iter().map(|t| t.spec().name).collect();
        let short = shortened_names(&names);
        self.servers
            .iter()
            .map(|server| {
                let own = self.tools.of(server.name());
                let offered = server.offered();
                McpServerStatus {
                    resource_count: offered.resources.items.len(),
                    more_resources: offered.resources.cut,
                    prompt_count: offered.prompts.items.len(),
                    more_prompts: offered.prompts.cut,
                    reading: Reading {
                        resources: offered.resources.reading,
                        prompts: offered.prompts.reading,
                    },
                    notes: offered.status_notes(),
                    name: server.name().to_owned(),
                    source: server.config.source,
                    transport: server.config.transport.kind(),
                    sandbox: server.config.transport.sandbox_label(),
                    variables: server.config.transport.variables_label(),
                    state: server.state(),
                    tool_count: own.len(),
                    definition_chars: own.iter().map(|t| definition_chars(&t.spec())).sum(),
                    shortened: own
                        .iter()
                        .filter_map(|t| short.get_key_value(&t.spec().name))
                        .map(|(name, short)| (name.clone(), short.clone()))
                        .collect(),
                    pid: server.pid(),
                }
            })
            .collect()
    }

    /// Characters of all MCP tool definitions; warn above [`DEFINITIONS_WARN_CHARS`].
    pub fn total_definition_chars(&self) -> usize {
        let tools = self.tools();
        tools.iter().map(|t| definition_chars(&t.spec())).sum()
    }

    /// The warning for the session start when [`Self::total_definition_chars`] is above
    /// [`DEFINITIONS_WARN_CHARS`].
    pub fn definitions_warning(&self) -> Option<String> {
        let total = self.total_definition_chars();
        (total > DEFINITIONS_WARN_CHARS).then(|| {
            format!(
                "{} {total} {} {DEFINITIONS_WARN_CHARS}{}",
                text::DEFINITIONS_TOO_BIG,
                text::DEFINITIONS_OVER,
                text::DEFINITIONS_HINT
            )
        })
    }

    /// Closes every connection, stops the children with their process trees and closes the sandbox.
    pub async fn shutdown(&self) {
        let mut stops = tokio::task::JoinSet::new();
        for server in &self.servers {
            let server = Arc::clone(server);
            stops.spawn(async move { server.shutdown().await });
        }
        while stops.join_next().await.is_some() {}
        self.sandbox.close();
    }
}

/// The warning about a server that did not start.
fn start_failed(server: &Server, error: &str) -> String {
    format!(
        "{} {}: {}: {error}",
        text::SERVER,
        server.name(),
        text::START_FAILED
    )
}

/// The servers of the settings, before any of them starts; those that must not are marked so.
fn not_started(
    servers: &McpServers,
    options: McpStartOptions,
    roots: Option<Arc<Roots>>,
    records: Option<Records>,
    tools: &SharedTools,
    changes: &watch::Sender<()>,
    mark: Box<SessionMarker>,
) -> Vec<Arc<Server>> {
    let held: Vec<_> = servers.values().map(|s| held_back(s, &options)).collect();
    let context = Arc::new(StartContext {
        mark,
        project_root: options.project_root,
        env: options.env,
        trusted_files: options.trusted_files,
        sandbox: options.sandbox,
        hidden_env: options.hidden_env,
        proxy: options.proxy,
        renewals: options.renewals,
        roots,
        records,
        tools: tools.downgrade(),
        changes: changes.clone(),
    });
    let server = |(config, held): (&McpServerConfig, Option<McpServerState>)| {
        let server = Server::new(config.clone(), Arc::clone(&context));
        tools.replace(server.name(), Vec::new());
        if let Some(state) = held {
            server.set_state(state);
        }
        Arc::new(server)
    };
    servers.values().zip(held).map(server).collect()
}

/// Tool or prompt names on one safe line, cut to [`MAX_NAMES_CHARS`].
fn names_list(names: &[&str]) -> String {
    line::line(&names.join(", "), MAX_NAMES_CHARS)
}

impl McpManager {
    /// Kills what is still running without waiting (process group / job object): for an exit
    /// that runs no destructors (`std::process::exit`), and for `Drop`.
    pub fn kill_now(&self) {
        for server in &self.servers {
            server.kill_now();
        }
        self.sandbox.close();
    }
}

impl Drop for McpManager {
    /// Kills what is still running without waiting (process group / job object), e.g. on a
    /// panic or Ctrl+C that skipped [`McpManager::shutdown`].
    fn drop(&mut self) {
        self.kill_now();
    }
}
