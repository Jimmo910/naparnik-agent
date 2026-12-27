//! Client tools: the [`Tool`] trait, its context, the registry and output truncation.
//!
//! `naparnik-core` knows the contract only; the built-in tools live in `naparnik-tools`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use naparnik_api::ClientTool;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

use crate::config::PermissionMode;
use crate::engine::{ToolHost, ToolQuestion};
use crate::model_text;
use crate::onec::support::SupportLock;
use crate::permissions::{PathGuard, PathVerdict};
use crate::protocol::{AgentQuestion, Decision, Event, Risk};
use crate::refusal::Note;
use crate::sandbox::CommandSandbox;

mod request_names;
mod server_calls;
mod text;
pub(crate) use request_names::OfferedTools;
pub use request_names::{MAX_REQUEST_NAME_CHARS, request_names, shortened_names};
pub(crate) use server_calls::server_call;
pub use server_calls::{known_names, server_call_name};

/// The marker of the program's restart without `NAPARNIK_API_KEY` (the key is in an
/// inherited pipe, `naparnik-cli` `keypipe.rs`): the number of that pipe's descriptor. Not secret.
pub const KEY_FD_VAR: &str = "NAPARNIK_KEY_FD";

/// Set last on programs launched for tools, hooks, checks and agents.
pub const CHILD_COMMAND_VAR: &str = "NAPARNIK_CHILD_COMMAND";

/// Variables removed from the environment of every program the agent starts (commands, checks,
/// MCP servers): the API key must not reach programs that could print it into the conversation,
/// and the restart marker [`KEY_FD_VAR`] must not make a child take a descriptor for the key.
pub const SCRUBBED_ENV: &[&str] = &["NAPARNIK_API_KEY", "NAPARNIK_API_KEY_FILE", KEY_FD_VAR];

/// Name, description and JSON Schema of a tool, as offered to the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

impl From<ToolSpec> for ClientTool {
    fn from(spec: ToolSpec) -> Self {
        Self {
            name: spec.name,
            description: spec.description,
            parameters: spec.parameters,
        }
    }
}

/// How a tool run ended; maps to the `status` of the `role: tool` answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutcome {
    Ok,
    Error,
    Timeout,
}

/// Result of a tool run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub status: ToolOutcome,
    /// What the model gets (already truncated by the tool when needed).
    pub text: String,
    /// What the front end shows instead of the start of `text`, e.g. a diff.
    pub display: Option<String>,
    /// The call named a file or directory that does not exist ([`ToolOutput::missing`]).
    pub missing: bool,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            status: ToolOutcome::Ok,
            text: text.into(),
            display: None,
            missing: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            status: ToolOutcome::Error,
            text: text.into(),
            display: None,
            missing: false,
        }
    }

    pub fn timeout(text: impl Into<String>) -> Self {
        Self {
            status: ToolOutcome::Timeout,
            text: text.into(),
            display: None,
            missing: false,
        }
    }

    /// The call named a file or directory that does not exist: an [`ToolOutcome::Error`] for the
    /// model, which front ends draw calmly, not as a failure or a refusal. `screen` is what the
    /// user reads.
    pub fn missing(text: impl Into<String>, screen: impl Into<String>) -> Self {
        Self {
            missing: true,
            ..Self::error(text).with_display(screen)
        }
    }

    /// The refusal to read `what`, a picture.
    pub fn picture(what: &str) -> Self {
        Self::error(model_text::picture(what)).with_display(text::picture(what))
    }

    pub fn with_display(mut self, display: impl Into<String>) -> Self {
        self.display = Some(display.into());
        self
    }
}

/// A path a call is going to touch, as the model gave it (relative to `cwd` or absolute).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathAccess {
    Read(PathBuf),
    Write(PathBuf),
}

/// Text encoding of a file as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Windows1251,
}

/// Dominant line ending of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

/// What `read_file` saw; `edit_file` / `write_file` need it and an unchanged file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRecord {
    pub mtime: Option<SystemTime>,
    pub len: u64,
    /// SHA-256 of the bytes on disk, including any BOM and original line endings.
    pub sha256: [u8; 32],
    pub encoding: TextEncoding,
    pub bom: bool,
    pub line_ending: LineEnding,
}

impl ReadRecord {
    pub fn new(
        meta: &std::fs::Metadata,
        bytes: &[u8],
        (encoding, bom, line_ending): (TextEncoding, bool, LineEnding),
    ) -> Self {
        Self {
            mtime: meta.modified().ok(),
            len: meta.len(),
            sha256: Self::digest(bytes),
            encoding,
            bom,
            line_ending,
        }
    }

    pub fn digest(bytes: &[u8]) -> [u8; 32] {
        Sha256::digest(bytes).into()
    }
}

/// Files read or written in this session, by canonical path.
#[derive(Debug, Default)]
pub struct ReadTracker {
    entries: Mutex<HashMap<PathBuf, ReadRecord>>,
    /// During an answer, look up known versions here and keep new reads in `entries`.
    session: Option<Arc<Self>>,
}

impl ReadTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn for_answer(self: &Arc<Self>) -> Arc<Self> {
        Arc::new(Self {
            session: Some(Arc::clone(self)),
            ..Self::default()
        })
    }

    fn records(&self) -> MutexGuard<'_, HashMap<PathBuf, ReadRecord>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Publish reads once, after all the calls finish. A cancelled batch drops pending reads.
    pub(crate) fn publish(&self) {
        if let Some(session) = &self.session {
            session.records().extend(self.records().drain());
        }
    }

    /// Records a successful read.
    pub fn record(&self, path: &Path, record: ReadRecord) {
        self.records().insert(path.to_path_buf(), record);
    }

    /// The model knows its own writes immediately. An earlier read in this answer
    /// must not replace the written version when the remaining reads are published.
    pub fn record_write(&self, path: &Path, record: ReadRecord) {
        if let Some(session) = &self.session {
            self.records().remove(path);
            session.record(path, record);
        } else {
            self.record(path, record);
        }
    }

    /// Forgets every file (after a compaction or a resume the model must read them again).
    pub fn clear(&self) {
        self.records().clear();
    }

    pub fn get(&self, path: &Path) -> Option<ReadRecord> {
        let source = self.session.as_deref().unwrap_or(self);
        source.records().get(path).cloned()
    }
}

/// Size and time limits for tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolLimits {
    /// Output given to the model, in characters (head and tail are kept).
    pub max_output_chars: usize,
    /// `run_command` default timeout.
    pub command_timeout: Duration,
    /// `run_command` upper bound for a requested timeout.
    pub max_command_timeout: Duration,
    /// Largest file `read_file` reads, in bytes.
    pub max_read_bytes: u64,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            max_output_chars: 30_000,
            command_timeout: Duration::from_secs(120),
            max_command_timeout: Duration::from_secs(600),
            max_read_bytes: 10 * 1024 * 1024,
        }
    }
}

/// Everything a tool run may use.
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// Directory relative paths and commands start from.
    pub cwd: PathBuf,
    /// Root of the project (the directory with `.git`, or `cwd`).
    pub project_root: PathBuf,
    /// Cancelled on interrupt: long tools must stop and return.
    pub cancel: CancellationToken,
    pub read_tracker: Arc<ReadTracker>,
    pub limits: ToolLimits,
    /// Events a tool may emit (e.g. `PlanUpdated`); `None` in tests that do not care.
    pub events: Option<UnboundedSender<Event>>,
    /// The policy's path guard (secret names and protected files such as the program key file);
    /// directory walkers use it through [`ToolContext::is_secret`] to skip what the policy denies.
    pub path_guard: Arc<PathGuard>,
    /// The id of the call being run, for events about it (`ToolOutputDelta`); set by the engine
    /// per call, `None` in a shared context and in tests that do not care.
    pub call_id: Option<String>,
    /// The session's command sandbox (`run_command` and the checks after edits start their
    /// processes through it); [`CommandSandbox::off`] in [`ToolContext::new`].
    pub sandbox: Arc<CommandSandbox>,
    /// The user approved running this call without the sandbox ([`Tool::escalation`]); set by
    /// the engine per call, only after the question. Tools must never bypass the sandbox
    /// without it.
    pub unsandboxed: bool,
    /// A call asking to run without the sandbox would be put to the user (false while
    /// confirmations are off); picks the wording of the sandbox denial hint.
    pub unsandboxed_asks: bool,
    /// The engine that runs the call: the user's answers ([`ToolContext::ask_user`]) and the live
    /// permission policy; `None` in [`ToolContext::new`].
    pub host: Option<ToolHost>,
    /// The session's guard of the objects on vendor support.
    pub support: Arc<SupportLock>,
}

impl ToolContext {
    /// A context with default limits, a fresh tracker, no event channel and a path guard with
    /// no protected files (secret names only).
    pub fn new(cwd: PathBuf, project_root: PathBuf) -> Self {
        let path_guard = Arc::new(PathGuard::new(&project_root, &[]));
        Self {
            cwd,
            project_root,
            cancel: CancellationToken::new(),
            read_tracker: Arc::new(ReadTracker::new()),
            limits: ToolLimits::default(),
            events: None,
            path_guard,
            call_id: None,
            sandbox: Arc::new(CommandSandbox::off()),
            unsandboxed: false,
            unsandboxed_asks: true,
            host: None,
            support: Arc::default(),
        }
    }

    /// This context for the call `call_id`.
    pub fn for_call(&self, call_id: &str) -> Self {
        Self {
            call_id: Some(call_id.to_owned()),
            ..self.clone()
        }
    }

    /// The policy would deny `path` (relative to `cwd` or absolute) as a secret: a secret file
    /// name ([`crate::permissions::is_secret_name`]) or a protected file, also through symlinks.
    pub fn is_secret(&self, path: &Path) -> bool {
        self.path_guard.check(path, &self.cwd, false) == PathVerdict::Secret
    }

    /// `path` is a protected file or lies in a protected directory (the program's own files, the
    /// home secrets): a directory walk does not enter such a directory.
    pub fn is_protected(&self, path: &Path) -> bool {
        self.path_guard.is_protected(path, &self.cwd)
    }

    /// `path` resolved against `cwd` (not normalised, not canonicalised).
    pub fn resolve(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.cwd.join(path)
        }
    }

    /// Asks the user and waits for the answer. A refusal without a question when nobody can answer
    /// (no engine, no running call, a non-interactive run) and when the turn is stopped.
    pub async fn ask_user(&self, question: ToolQuestion) -> Decision {
        match (&self.host, &self.call_id) {
            (Some(host), Some(call_id)) => host.ask(call_id, question).await,
            _ => Note::NonInteractive.decision(),
        }
    }

    /// Waits until the user asks the running agents to finish
    /// ([`crate::protocol::Op::FinishAgents`]). Cancel safe.
    pub async fn finish_asked(&self) {
        match &self.host {
            Some(host) => host.finish_asked().await,
            None => std::future::pending().await,
        }
    }

    /// Sends an event to the front end, if anyone listens.
    pub fn emit(&self, event: Event) {
        if let Some(tx) = &self.events {
            let _ = tx.send(event);
        }
    }
}

/// A client tool.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Name (`^[a-zA-Z0-9_-]+$`), description and JSON Schema.
    fn spec(&self) -> ToolSpec;

    /// Offered to the model now (in the `tools` of the next message). Default: always. A tool
    /// that is not offered can still be called (it answers for itself).
    fn offered(&self) -> bool {
        true
    }

    /// The session has this permission mode now: told at its start and after every change, for a tool
    /// that is offered in some modes only. Default: nothing.
    fn mode_changed(&self, _mode: PermissionMode) {}

    /// [`Tool::spec`] as offered with the next message. A tool whose parameters depend on the state
    /// of the project looks at it here; quick, and never blocks the engine. Default: `spec`.
    async fn current_spec(&self) -> ToolSpec {
        self.spec()
    }

    /// The error of a call that cannot work whatever the user answers: the engine returns it
    /// instead of asking, and does not run the call. Quick, changes nothing, never blocks the
    /// engine. Default: nothing is known before the run.
    async fn precheck(&self, _args: &Value, _ctx: &ToolContext) -> Option<ToolOutput> {
        None
    }

    /// The name the permission policy and the hooks know this call by, when it is not the tool's own:
    /// one tool that speaks to every MCP server gives [`server_call_name`] of the server its arguments
    /// name, and the [`Tool::summary`] of the call then begins with `<server>:`. Default: its own.
    fn decided_as(&self, _args: &Value) -> Option<String> {
        None
    }

    /// What the call with these arguments may change.
    fn risk(&self, args: &Value, ctx: &ToolContext) -> Risk;

    /// Paths the call reads or writes, for the path guard. Of an edit they are asked for again right
    /// before it runs. Default: none.
    fn paths(&self, _args: &Value, _ctx: &ToolContext) -> Vec<PathAccess> {
        Vec::new()
    }

    /// One line for approval requests and rules: the path relative to the project root for file
    /// tools, the command line for `run_command`.
    fn summary(&self, args: &Value, ctx: &ToolContext) -> String;

    /// What the call would change, shown with its approval question (the unified diff of an
    /// edit), computed without changing anything. Blocking (it may read files): the engine runs
    /// it off its task. `None`: nothing to show, or the call would fail. Default: `None`.
    fn preview(&self, _args: &Value, _ctx: &ToolContext) -> Option<String> {
        None
    }

    /// The call asks to run without the command sandbox (`run_command` with `unsandboxed: true`):
    /// the model's reason. Such a call is always asked about (every mode, `allow` rules never
    /// cover it, no "allow always"; refused in `exec`) unless confirmations are off (`--yolo`:
    /// it runs at once, also in `exec`, unless an `ask` rule covers it) and then runs with
    /// [`ToolContext::unsandboxed`] set. Default: `None`.
    fn escalation(&self, _args: &Value) -> Option<String> {
        None
    }

    /// Why this call is asked about in every mode, whatever the rules and the confirmations switch
    /// allow (no "allow always"; refused without a user interface). A refusal of the policy stands.
    /// Quick, never blocks the engine. Default: `None`.
    fn must_ask(&self, _args: &Value, _ctx: &ToolContext) -> Option<String> {
        None
    }

    /// What the call would do is not known yet, but an earlier call of the same message may still
    /// settle it (the patch of an agent that has not run). Such a call is decided, and asked about,
    /// when its turn to run comes, not with the other calls. Default: no.
    fn waits_for_earlier(&self, _args: &Value, _ctx: &ToolContext) -> bool {
        false
    }

    /// The call starts an agent: the question about it offers more answers. Default: `None`.
    fn agent_question(&self, _args: &Value, _ctx: &ToolContext) -> Option<AgentQuestion> {
        None
    }

    /// Calls of this tool run together with the other parallel and read-only calls of the same
    /// message, whatever their risk; each is still decided and asked about as usual. Default: only
    /// read-only calls do.
    fn parallel(&self) -> bool {
        false
    }

    /// Runs the call. Never panics on bad arguments: returns an `Error` output instead.
    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput;
}

/// Why a tool cannot be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("invalid tool name {0:?}: only latin letters, digits, '_' and '-' are allowed")]
    InvalidName(String),
    #[error("tool {0:?} is registered twice")]
    Duplicate(String),
}

/// The client tools of a session, in registration order; the [`SharedTools`] have their place among
/// them ([`ToolRegistry::share`]).
#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: Vec<Arc<dyn Tool>>,
    shared: SharedTools,
    /// How many of `tools` go before the shared ones.
    shared_at: usize,
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.names()).finish()
    }
}

/// By server.
type Tools = BTreeMap<String, Vec<Arc<dyn Tool>>>;

/// The tools of the MCP servers, by server. They change while a session runs: each time a server has
/// said what it offers, its tools are replaced as a whole. A handle to one collection: whoever has a
/// clone (the servers, every clone of a [`ToolRegistry`]) sees the same tools.
#[derive(Clone, Default)]
pub struct SharedTools(Arc<Mutex<Tools>>);

/// [`SharedTools`] for a tool's own server, which must not keep its tools alive.
#[derive(Clone, Default)]
pub struct WeakSharedTools(Weak<Mutex<Tools>>);

impl WeakSharedTools {
    pub fn upgrade(&self) -> Option<SharedTools> {
        self.0.upgrade().map(SharedTools)
    }
}

impl SharedTools {
    fn servers(&self) -> MutexGuard<'_, Tools> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `tools` are all that `server` offers now; one with an invalid name is left out.
    pub fn replace(&self, server: &str, mut tools: Vec<Arc<dyn Tool>>) {
        tools.retain(|tool| is_valid_tool_name(&tool.spec().name));
        self.servers().insert(server.to_owned(), tools);
    }

    /// The tools of `server` that are offered now.
    pub fn of(&self, server: &str) -> Vec<Arc<dyn Tool>> {
        let mut tools = self.servers().get(server).cloned().unwrap_or_default();
        tools.retain(|tool| tool.offered());
        tools
    }

    /// The tools of all servers that are offered now, in the order of the servers' names.
    pub fn list(&self) -> Vec<Arc<dyn Tool>> {
        let mut tools: Vec<_> = self.servers().values().flatten().cloned().collect();
        tools.retain(|tool| tool.offered());
        tools
    }

    pub fn downgrade(&self) -> WeakSharedTools {
        WeakSharedTools(Arc::downgrade(&self.0))
    }
}

/// The name prefix of the tools of MCP servers: `mcp__<server>__<tool>` (`naparnik-mcp`).
pub const MCP_TOOL_PREFIX: &str = "mcp__";

/// The tool that reads the resources of all MCP servers (`naparnik-mcp`). Lists of tools change with
/// it as with those of the servers.
pub const MCP_RESOURCE_TOOL: &str = "read_mcp_resource";

/// A client tool of an MCP server (its name starts with [`MCP_TOOL_PREFIX`]). The permission
/// policy treats such a tool as mutating whatever it reports.
pub fn is_mcp_tool(name: &str) -> bool {
    name.starts_with(MCP_TOOL_PREFIX)
}

/// `^[a-zA-Z0-9_-]+$` (the server answers 422 to anything else). A name of any length is valid
/// here: a request has a long one shortened ([`request_names`]).
pub fn is_valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) -> Result<(), RegistryError> {
        let name = tool.spec().name;
        if !is_valid_tool_name(&name) {
            return Err(RegistryError::InvalidName(name));
        }
        if self.get(&name).is_some() {
            return Err(RegistryError::Duplicate(name));
        }
        self.tools.push(tool);
        Ok(())
    }

    /// From now on this registry and its clones also offer the tools `shared` has at the time, after
    /// the tools registered so far.
    pub fn share(&mut self, shared: SharedTools) {
        self.shared = shared;
        self.shared_at = self.tools.len();
    }

    /// The registered tools and the shared ones; of two with one name the registered one.
    fn all(&self) -> Vec<Arc<dyn Tool>> {
        let mut shared = self.shared.list();
        shared.retain(|tool| {
            let name = tool.spec().name;
            !self.tools.iter().any(|t| t.spec().name == name)
        });
        let mut all = self.tools.clone();
        all.splice(self.shared_at..self.shared_at, shared);
        all
    }

    /// Drops the tools whose name `keep` does not take. This registry then has the tools it has now
    /// and no more: it leaves the [`SharedTools`], which stay as they are for the others.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        let mut kept = self.all();
        kept.retain(|tool| keep(&tool.spec().name));
        *self = Self {
            tools: kept,
            ..Self::default()
        };
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.all().into_iter().find(|t| t.spec().name == name)
    }

    /// A configured server owns its prefix even when its list is empty.
    pub(crate) fn belongs_to_mcp(&self, name: &str) -> bool {
        let Some(rest) = name.strip_prefix(MCP_TOOL_PREFIX) else {
            return name == MCP_RESOURCE_TOOL;
        };
        if let Some((server, _)) = rest.split_once("__") {
            return !server.is_empty() && self.shared.servers().contains_key(server);
        }
        // A long server name itself can be shortened by free_name.
        name.len() == MAX_REQUEST_NAME_CHARS
            && rest.split_once('_').is_some_and(|(prefix, suffix)| {
                let hash = suffix.split('_').next().unwrap_or_default();
                !prefix.is_empty()
                    && hash.len() == 8
                    && hash.bytes().all(|b| b.is_ascii_hexdigit())
                    && self.shared.servers().keys().any(|s| s.starts_with(prefix))
            })
    }

    pub fn names(&self) -> Vec<String> {
        self.all().iter().map(|t| t.spec().name).collect()
    }

    /// Tells every tool the mode of the session ([`Tool::mode_changed`]).
    pub(crate) fn mode_changed(&self, mode: PermissionMode) {
        for tool in self.all() {
            tool.mode_changed(mode);
        }
    }

    /// The `tools` field of the next user message: the tools offered now ([`Tool::offered`]),
    /// each by its [`Tool::current_spec`], a name too long for the API shortened.
    pub async fn current_tools(&self) -> Vec<ClientTool> {
        self.for_message().await.0
    }

    /// [`Self::current_tools`] by their [`Tool::spec`]: no look at the project.
    pub fn client_tools(&self) -> Vec<ClientTool> {
        let all = self.all();
        let offered = all.iter().filter(|t| t.offered());
        self.with_request_names(offered.map(|t| t.spec().into()).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.all().is_empty()
    }
}

/// Keeps the head and the tail of `text` within `max_chars` characters; the middle is replaced
/// by a marker with the number of omitted characters (English: the text goes to the model).
/// Never cuts inside a character.
pub fn truncate_middle(text: &str, max_chars: usize) -> String {
    truncate_middle_with(text, max_chars, model_text::omitted)
}

/// [`truncate_middle`] for the model and, if `text` was cut, the same cut with the marker in
/// Russian for the screen.
pub fn truncate_for_both(text: &str, max_chars: usize) -> (String, Option<String>) {
    let model = truncate_middle(text, max_chars);
    let screen =
        (model != text).then(|| truncate_middle_with(text, max_chars, crate::text::omitted));
    (model, screen)
}

/// [`truncate_middle`] with the marker made by `marker` from the number of omitted characters.
pub fn truncate_middle_with(
    text: &str,
    max_chars: usize,
    marker: impl FnOnce(usize) -> String,
) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let marker_budget = 64.min(max_chars);
    let keep = max_chars - marker_budget;
    let head = keep / 2;
    let tail = keep - head;
    let omitted = total - head - tail;
    let head_end = text.char_indices().nth(head).map_or(text.len(), |(i, _)| i);
    let tail_start = text
        .char_indices()
        .nth(total - tail)
        .map_or(text.len(), |(i, _)| i);
    format!(
        "{}\n{}\n{}",
        &text[..head_end],
        marker(omitted),
        &text[tail_start..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Named(&'static str);

    #[async_trait]
    impl Tool for Named {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.0.into(),
                description: "d".into(),
                parameters: json!({"type": "object"}),
            }
        }
        fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
            Risk::ReadOnly
        }
        fn summary(&self, _: &Value, _: &ToolContext) -> String {
            String::new()
        }
        async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
            ToolOutput::ok("done")
        }
    }

    #[test]
    fn registry_validates_names_and_duplicates() {
        let mut r = ToolRegistry::new();
        r.register(Arc::new(Named("read_file"))).unwrap();
        r.register(Arc::new(Named("run-command2"))).unwrap();
        assert_eq!(
            r.register(Arc::new(Named("read_file"))),
            Err(RegistryError::Duplicate("read_file".into()))
        );
        for bad in ["выполнить", "a b", "", "x.y"] {
            assert!(
                matches!(
                    r.register(Arc::new(Named(bad))),
                    Err(RegistryError::InvalidName(_))
                ),
                "{bad}"
            );
        }
        assert_eq!(r.names(), ["read_file", "run-command2"]);
        assert!(r.get("read_file").is_some() && r.get("nope").is_none());
        let tools = r.client_tools();
        assert_eq!(tools[0].name, "read_file");
        assert_eq!(tools[0].parameters, json!({"type": "object"}));
    }

    fn named(names: &[&'static str]) -> Vec<Arc<dyn Tool>> {
        let tool = |name: &&'static str| Arc::new(Named(name)) as Arc<dyn Tool>;
        names.iter().map(tool).collect()
    }

    #[test]
    fn mcp_servers_own_their_full_and_short_request_names() {
        for size in [48, 49, 50, 60] {
            let shared = SharedTools::default();
            let mut registry = ToolRegistry::new();
            registry.share(shared.clone());
            let server = "a".repeat(size);
            shared.replace(&server, vec![]);
            let name = format!("mcp__{server}__warehouse_report");
            assert!(registry.belongs_to_mcp(&name));
            let short = request_names(&[name]);
            assert!(registry.belongs_to_mcp(&short[0]));
            assert!(!registry.belongs_to_mcp("mcp__a__warehouse_report"));
            assert!(!registry.belongs_to_mcp("mcp__knowledge-hub__Search_ITS"));
        }
    }

    /// What a server offers now is what every clone of the registry has, at the place of the servers:
    /// a tool that is gone is gone, an empty list empties.
    #[test]
    fn the_tools_of_a_server_are_replaced_as_a_whole_in_every_clone() {
        let shared = SharedTools::default();
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(Named("read_file"))).unwrap();
        registry.share(shared.clone());
        registry.register(Arc::new(Named("skill"))).unwrap();
        let of_the_engine = registry.clone();
        shared.replace(
            "b",
            named(&["mcp__b__one", "mcp__b__two", "read_file", "no name"]),
        );
        shared.replace("a", named(&["mcp__a__one"]));
        assert_eq!(
            of_the_engine.names(),
            [
                "read_file",
                "mcp__a__one",
                "mcp__b__one",
                "mcp__b__two",
                "skill"
            ]
        );
        assert_eq!(of_the_engine.client_tools().len(), 5);

        shared.replace("b", named(&["mcp__b__two", "mcp__b__three"]));
        assert!(of_the_engine.get("mcp__b__one").is_none());
        assert!(of_the_engine.get("mcp__b__three").is_some());
        shared.replace("b", Vec::new());
        assert_eq!(of_the_engine.names(), ["read_file", "mcp__a__one", "skill"]);
        assert!(shared.of("b").is_empty());
    }

    /// A clone that was filtered has what the filter took, also when a server comes later; the
    /// original is as it was.
    #[test]
    fn a_filtered_clone_gets_no_shared_tool_the_filter_did_not_take() {
        let shared = SharedTools::default();
        let mut registry = ToolRegistry::new();
        registry.register(Arc::new(Named("read_file"))).unwrap();
        registry.share(shared.clone());
        shared.replace("a", named(&["mcp__a__one", "mcp__a__two"]));

        let mut filtered = registry.clone();
        filtered.retain(|name| name == "mcp__a__two");
        let mut none = registry.clone();
        none.retain(|_| false);
        shared.replace("b", named(&["mcp__b__one"]));
        assert_eq!(filtered.names(), ["mcp__a__two"]);
        assert!(none.is_empty() && none.get("mcp__a__one").is_none());
        assert_eq!(
            registry.names(),
            ["read_file", "mcp__a__one", "mcp__a__two", "mcp__b__one"]
        );
    }

    #[test]
    fn truncation_keeps_head_and_tail() {
        assert_eq!(truncate_middle("short", 10), "short");
        let text: String = (0..1000)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let cut = truncate_middle(&text, 200);
        assert!(cut.chars().count() <= 200 + 40, "{}", cut.chars().count());
        assert!(cut.starts_with(&text[..60]));
        assert!(cut.ends_with(&text[text.len() - 60..]));
        assert!(cut.contains("[… 864 characters omitted …]"), "{cut}");
        let (model, screen) = truncate_for_both(&text, 200);
        assert_eq!(model, cut);
        assert!(screen.unwrap().contains("[… пропущено символов: 864 …]"));
        assert_eq!(truncate_for_both("short", 10), ("short".to_owned(), None));
    }

    #[test]
    fn truncation_never_splits_a_character() {
        let text = "ж".repeat(500) + &"🙂".repeat(500);
        for max in [1, 2, 63, 64, 65, 100, 333, 999] {
            let cut = truncate_middle(&text, max);
            // A valid String already proves no split; also check the pieces are whole characters.
            let head: String = cut.chars().take_while(|c| *c == 'ж').collect();
            assert!(text.starts_with(&head));
        }
    }

    #[test]
    fn tracker_and_context() {
        let ctx = ToolContext::new(PathBuf::from("/p/sub"), PathBuf::from("/p"));
        assert_eq!(
            ctx.resolve(Path::new("a.txt")),
            PathBuf::from("/p/sub/a.txt")
        );
        let rec = ReadRecord {
            mtime: None,
            len: 3,
            sha256: ReadRecord::digest(b"abc"),
            encoding: TextEncoding::Utf8,
            bom: false,
            line_ending: LineEnding::Lf,
        };
        ctx.read_tracker.record(Path::new("/p/a"), rec.clone());
        assert_eq!(ctx.read_tracker.get(Path::new("/p/a")), Some(rec));
        assert_eq!(ctx.read_tracker.get(Path::new("/p/b")), None);
    }

    #[test]
    fn secrets_follow_the_guard() {
        let mut ctx = ToolContext::new(PathBuf::from("/p"), PathBuf::from("/p"));
        assert!(ctx.is_secret(Path::new("sub/.env")));
        assert!(ctx.is_secret(Path::new("/elsewhere/id_rsa")));
        assert!(!ctx.is_secret(Path::new("conf/api_key")));
        ctx.path_guard = Arc::new(PathGuard::new(
            Path::new("/p"),
            &[PathBuf::from("/p/conf/api_key")],
        ));
        assert!(ctx.is_secret(Path::new("conf/api_key")));
        assert!(!ctx.is_secret(Path::new("conf/other")));
    }

    #[tokio::test]
    async fn tools_can_emit_events() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = ToolContext::new(PathBuf::from("/p"), PathBuf::from("/p"));
        ctx.events = Some(tx);
        ctx.emit(Event::TurnStarted);
        assert_eq!(rx.recv().await, Some(Event::TurnStarted));
        assert_eq!(
            Named("x").run(json!({}), &ctx).await,
            ToolOutput::ok("done")
        );
    }
}
