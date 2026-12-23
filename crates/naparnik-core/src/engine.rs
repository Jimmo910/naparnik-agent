//! The agent engine: one tokio task that owns the conversation state, takes [`Op`]s and emits
//! [`Event`]s (`docs/ARCHITECTURE.md` §3.2 "Ход", `docs/NAPARNIK_API.md` §3-§5).
//!
//! A front end calls [`Engine::spawn`], sends ops through [`EngineHandle::ops`] and reads events
//! from [`EngineHandle::events`]. Every turn (an [`Op::UserInput`]) ends with exactly one of
//! [`Event::TurnCompleted`], [`Event::TurnInterrupted`] or [`Event::Error`]; a completed turn is
//! preceded by [`Event::Budget`] when the budget could be fetched within [`BUDGET_TIMEOUT`] (an
//! interrupt gives the fetch up; the turn still ends with `TurnCompleted`). [`Op::Compact`] ends
//! with [`Event::Compacted`], [`Event::Error`] or, when interrupted, [`Event::Warning`].
//!
//! State: the conversation uuid (created on the first input), the leaf (uuid of the last message
//! the server stored on our branch), the unanswered tool calls of the leaf assistant message, and
//! whether the next user message must carry the environment preamble.
//!
//! Journal ([`EngineConfig::journal`]): the user ops (UserInput, Approval, SetMode, Compact, Rewind,
//! NewConversation, Rename) as they arrive, every event (the sink drops the deltas itself), and a
//! [`SessionState`] whenever it changes. The first write error becomes one [`Event::Warning`] and
//! the journal is switched off; the turn goes on. Events of tools (`PlanUpdated`) pass through the
//! engine, so they are journaled too.
//!
//! Messages typed during a turn ([`EngineHandle::queue`]) go to the model after the running calls,
//! in the same turn; each that the server took is an [`Event::UserMessage`] of its own
//! (`engine::steer`).
//!
//! Background commands ([`EngineConfig::background`]): one that has ended is named once to the model,
//! with the next tool result or in front of the next user message; those still running are named
//! with a preamble that is due again.
//!
//! Auto-compaction ([`EngineConfig::compact`], `docs/NAPARNIK_API.md` §9): when the last
//! [`Event::Usage`] shows `context_tokens / max_context >= auto_threshold`, the next input first
//! compacts the conversation; inside a turn the same happens after a round's results were sent
//! when the share reaches [`IN_TURN_COMPACT_THRESHOLD`] (or `auto_threshold` if higher) and the
//! model asked for more calls. After any compaction the leaf stays, the preamble is due again
//! (with the last plan, if any) and the read tracker is emptied. A compaction (of any outcome)
//! holds auto-compaction back (both checks, between turns and in a turn) until a usage report
//! since it showed the context below the threshold of the check, or at least
//! [`COMPACT_REGROWTH`] of `max_context` added on top of the size after the compaction (or
//! [`Op::NewConversation`]): a compaction that did not shrink the context is not repeated every
//! round. `compact_limited` and a failed auto-compaction warn once per conversation.
//!
//! Budget ([`EngineConfig::budget`]): every fetched budget warns once per limit and session when
//! the limit's use reaches `warn_percent`. When the last known use of a limit is at or above
//! `stop_percent`, the next turn first asks [`ApprovalKind::ContinueTurn`] (a refusal ends it
//! with [`Event::TurnInterrupted`], nothing is sent); without an interface it ends with
//! `Event::Error { kind: BudgetExceeded }` whose message has the reset time (`exec` maps it to
//! exit code 3), unless [`EngineConfig::ignore_budget`]. Each completed turn ends with
//! [`Event::Budget`] (if fetched), [`Event::Status`], then [`Event::TurnCompleted`].

mod added_dirs;
mod agent_answers;
mod btw;
mod client_call;
mod closing;
mod hooks;
mod live_rules;
mod results;
mod rewind;
mod server_calls;
mod steer;
mod title;

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::StreamExt;
use naparnik_api::{
    ApiError, Budget, BudgetLimit, ConversationParams, ErrorKind, EventStream, OutgoingMessage,
    Role, SleepFn, StreamEvent, ToolCall, ToolContent, ToolStatus,
};
use serde_json::Value;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::backend::Backend;
use crate::background::Background;
use crate::config::{
    BudgetSettings, CompactSettings, IN_TURN_COMPACT_THRESHOLD, ServerToolsSettings,
};
use crate::hooks::HookRunner;
use crate::permissions::PermissionPolicy;
use crate::preamble::{InstructionFile, PreambleFacts};
use crate::protocol::{ApprovalKind, CallStatus, Decision, Event, Op, PlanItem, ToolCallInfo};
use crate::queue::MessageQueue;
use crate::refusal::Note;
use crate::rules::Rules;
use crate::sandbox::CommandSandbox;
use crate::session::{self, JournalRecord, JournalSink, PendingCall, SessionState};
use crate::tool::{ReadTracker, Tool, ToolLimits, ToolRegistry};
use crate::{model_text, server_tools, text};

mod skill_tools;
mod tool_host;
mod user_command;
pub use agent_answers::{PersistAgentsFn, QuestionKey};
pub use skill_tools::{SkillToolCall, SkillToolResults, SkillTools};
pub use tool_host::{ToolHost, ToolQuestion};

/// Read-only and [`Tool::parallel`] calls of one assistant message run at most this many at a time.
pub const MAX_PARALLEL_READS: usize = 8;
/// The pause before the one retry of a send answered with 409 `conflict`.
pub const CONFLICT_RETRY_DELAY: Duration = Duration::from_secs(2);
/// The longest wait for the budget after a turn: [`Event::TurnCompleted`] is not delayed more.
pub const BUDGET_TIMEOUT: Duration = Duration::from_secs(10);
/// Default for [`EngineConfig::max_rounds_per_turn`].
pub const DEFAULT_MAX_ROUNDS_PER_TURN: u32 = 50;
/// `output_preview` of [`Event::ToolCallFinished`] keeps at most this many characters.
pub const PREVIEW_CHARS: usize = 2000;
/// After a compaction, auto-compaction comes back once this share of `max_context` was added on
/// top of the size after the compaction (see the module docs). Small enough to be reachable
/// from any threshold up to 0.90.
pub const COMPACT_REGROWTH: f64 = 0.10;

/// Saves an "allow always" rule in the user configuration for this project.
/// `Ok` is the note for the user, emitted as [`Event::Notice`]; an error text becomes an
/// [`Event::Warning`], and the rule still applies for the session. It must not print: the
/// rule holds model text, and a front end (the TUI) may own the terminal.
pub type PersistRuleFn = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

/// Where the environment preamble comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreambleSource {
    /// No preamble (tests, raw sessions).
    None,
    /// A ready text (`<naparnik_env>…</naparnik_env>`).
    Text(String),
    /// Built with [`crate::preamble::build_preamble`] each time it is due; the mode is taken from
    /// the policy at that moment, so `SetMode` is reflected after a compact.
    Build {
        facts: Box<PreambleFacts>,
        files: Vec<InstructionFile>,
    },
}

/// Where a resumed session continues (from the last state line of its journal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeState {
    pub conversation_uuid: String,
    /// The parent of the next message.
    pub leaf_uuid: Option<String>,
    /// Unanswered calls of the leaf: closed with `rejected` + `no_generate` before the first
    /// new input.
    pub pending_calls: Vec<PendingCall>,
    /// As saved; a resume makes the preamble due anyway (the files must be read again).
    pub preamble_due: bool,
    /// `(context_tokens, max_context)` of the conversation's last [`Event::Usage`] (none after
    /// a later compaction): the between-turns compaction check works for the first input.
    pub last_usage: Option<(u64, u64)>,
    /// The session title from `RenameChat` or `/rename`, kept in the state lines written after
    /// the resume.
    pub title: Option<String>,
    /// Directories that were added to the project: the first message asks about them.
    pub extra_dirs: Vec<PathBuf>,
    /// The user gave the title (`/rename`): `RenameChat` must not change it.
    pub title_by_user: bool,
}

impl ResumeState {
    /// From a journal state line; `None` if the session had no conversation yet. The mode of
    /// the state is applied by the front end (it builds the policy).
    pub fn from_state(state: &SessionState) -> Option<Self> {
        Some(Self {
            conversation_uuid: state.conversation_uuid.clone()?,
            leaf_uuid: state.leaf_uuid.clone(),
            pending_calls: state.pending_calls.clone(),
            preamble_due: state.preamble_due,
            last_usage: None,
            title: state.title.clone(),
            extra_dirs: state.extra_dirs.clone(),
            title_by_user: false,
        })
    }

    /// From a journal: its last state line (see [`ResumeState::from_state`]) and the last
    /// [`Event::Usage`] of the conversation, unless a compaction, a new conversation or
    /// [`Op::NewConversation`] came after it.
    pub fn from_journal(journal: &session::Journal) -> Option<Self> {
        let mut resume = Self::from_state(journal.last_state.as_ref()?)?;
        let last = journal
            .records
            .iter()
            .rev()
            .find_map(|record| match record {
                JournalRecord::Event {
                    event:
                        Event::Usage {
                            context_tokens,
                            max_context,
                            ..
                        },
                    ..
                } => Some(Some((*context_tokens, *max_context))),
                JournalRecord::Event {
                    event: Event::Compacted { .. } | Event::ConversationStarted { .. },
                    ..
                }
                | JournalRecord::Op {
                    op: Op::NewConversation,
                    ..
                } => Some(None),
                JournalRecord::Op {
                    op: Op::Rewind(request),
                    ..
                } if request.to.is_some() => Some(None),
                _ => None,
            });
        resume.last_usage = last.flatten();
        resume.title_by_user = title::renamed_by_user(&journal.records);
        Some(resume)
    }
}

/// Settings of one engine.
pub struct EngineConfig {
    /// Goes into [`Event::SessionStarted`].
    pub session_id: String,
    /// Directory relative paths and commands start from.
    pub cwd: PathBuf,
    pub project_root: PathBuf,
    /// Languages and title of a new conversation.
    pub conversation: ConversationParams,
    /// Auto-accept list and the in-a-row limit for server tools.
    pub server_tools: ServerToolsSettings,
    /// Tool-result rounds in one turn before asking "continue?".
    pub max_rounds_per_turn: u32,
    pub preamble: PreambleSource,
    /// The live rule files: read again before every user message instead of the files of
    /// [`PreambleSource::Build`]; `None`: those stay as they are.
    pub rules: Option<Arc<Rules>>,
    pub limits: ToolLimits,
    /// Shared by all tools of the session.
    pub read_tracker: Arc<ReadTracker>,
    /// The pause before the 409 retry (injectable for tests).
    pub sleep: SleepFn,
    /// Persists "allow always" rules; `None`: session only.
    pub persist_rule: Option<PersistRuleFn>,
    /// The same for the consent to agents without questions.
    pub persist_agents: Option<PersistAgentsFn>,
    /// Warnings of the front end's session setup (journal off, mode narrowed, ...), emitted as
    /// [`Event::Warning`] right before [`Event::SessionStarted`], so every front end shows them
    /// its own way (sanitized; the TUI in its history) instead of a direct print.
    pub start_warnings: Vec<String>,
    /// `exec`: every `Ask` is answered as a refusal ([`Note::NonInteractive`]) without an
    /// [`Event::ApprovalRequested`]; the refusal is visible as `ToolCallFinished { rejected }`.
    pub non_interactive: bool,
    /// The session journal; `None`: not written.
    pub journal: Option<Box<dyn JournalSink>>,
    /// Where the earlier contents of changed files are kept for `/rewind` ([`crate::rewind`]);
    /// used only with a journal.
    pub backups: Option<Arc<crate::rewind::Backups>>,
    /// Continue this conversation. Before [`Event::SessionStarted`] the engine checks it exists
    /// ([`Backend::get_conversation`]); if it is gone, `SessionStarted` has no conversation and
    /// [`Event::ResumeFailed`] follows. Otherwise the next message goes under the saved leaf,
    /// the saved pending calls are closed first, the preamble is due with
    /// [`model_text::RESUMED_NOTE`], and the read tracker is emptied.
    pub resume: Option<ResumeState>,
    /// Automatic compaction (`[compact]` of the settings).
    pub compact: CompactSettings,
    /// Warning and stop thresholds of the key's limits (`[budget]` of the settings).
    pub budget: BudgetSettings,
    /// No stop at `budget.stop_percent` (`exec --ignore-budget`); warnings stay.
    pub ignore_budget: bool,
    /// Fetch the budget before the first turn, so the stop applies to it too (`exec`, whose
    /// only turn is the first). Otherwise the stop uses the budget fetched after each turn.
    pub prefetch_budget: bool,
    /// The zone reset times in budget warnings and stops are shown in (local time, no offset,
    /// as `/status` shows them: [`crate::time::local_time`]); the system zone by default.
    pub time_zone: jiff::tz::TimeZone,
    /// The command sandbox of the session ([`crate::sandbox`]); off by default.
    pub sandbox: Arc<CommandSandbox>,
    /// The session's background commands, whose ends the model is told about.
    pub background: Background,
    /// The user's commands on events ([`crate::hooks`]); `None`: no hooks.
    pub hooks: Option<Arc<dyn HookRunner>>,
    /// Edits of objects locked by vendor support; an agent shares it with its session.
    pub support: Arc<crate::onec::support::SupportLock>,
}

impl EngineConfig {
    /// Defaults: Russian/1C conversation, default server-tool settings, 50 rounds, no preamble,
    /// default limits, `tokio::time::sleep`, no persistence, interactive.
    pub fn new(cwd: PathBuf, project_root: PathBuf) -> Self {
        let defaults = crate::config::Settings::default();
        Self {
            session_id: String::new(),
            cwd,
            project_root,
            conversation: ConversationParams::default(),
            server_tools: defaults.server_tools,
            max_rounds_per_turn: DEFAULT_MAX_ROUNDS_PER_TURN,
            preamble: PreambleSource::None,
            rules: None,
            limits: ToolLimits::default(),
            read_tracker: Arc::new(ReadTracker::new()),
            sleep: Arc::new(|d| Box::pin(tokio::time::sleep(d))),
            persist_rule: None,
            persist_agents: None,
            start_warnings: Vec::new(),
            non_interactive: false,
            journal: None,
            backups: None,
            resume: None,
            compact: defaults.compact,
            budget: defaults.budget,
            ignore_budget: false,
            prefetch_budget: false,
            time_zone: jiff::tz::TimeZone::system(),
            sandbox: Arc::new(CommandSandbox::off()),
            background: Background::default(),
            hooks: None,
            support: Arc::default(),
        }
    }
}

impl std::fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineConfig")
            .field("session_id", &self.session_id)
            .field("cwd", &self.cwd)
            .field("project_root", &self.project_root)
            .field("conversation", &self.conversation)
            .field("server_tools", &self.server_tools)
            .field("max_rounds_per_turn", &self.max_rounds_per_turn)
            .field("preamble", &self.preamble)
            .field("limits", &self.limits)
            .field("persist_rule", &self.persist_rule.is_some())
            .field("start_warnings", &self.start_warnings)
            .field("non_interactive", &self.non_interactive)
            .field("journal", &self.journal.is_some())
            .field("resume", &self.resume)
            .field("compact", &self.compact)
            .field("budget", &self.budget)
            .field("ignore_budget", &self.ignore_budget)
            .field("prefetch_budget", &self.prefetch_budget)
            .field("time_zone", &self.time_zone.iana_name())
            .field("sandbox", &self.sandbox.status_line())
            .finish_non_exhaustive()
    }
}

/// The front end's side of a running engine.
#[derive(Debug)]
pub struct EngineHandle {
    pub ops: UnboundedSender<Op>,
    pub events: UnboundedReceiver<Event>,
    /// Ends after [`Op::Shutdown`] or when `ops` is dropped.
    pub task: JoinHandle<()>,
    /// Runs the `!tool(...)` calls of `.workmate` skills with the engine's live policy.
    pub skill_tools: SkillTools,
    /// The live policy.
    pub policy: tokio::sync::watch::Receiver<PermissionPolicy>,
    /// What the user types during a turn; see [`crate::queue`].
    pub queue: MessageQueue,
}

/// Entry point; see the module docs.
pub struct Engine;

impl Engine {
    /// Starts the engine task on the current tokio runtime. The first event is
    /// [`Event::SessionStarted`].
    pub fn spawn(
        backend: Arc<dyn Backend>,
        tools: ToolRegistry,
        policy: PermissionPolicy,
        mut config: EngineConfig,
    ) -> EngineHandle {
        let (ops_tx, ops_rx) = mpsc::unbounded_channel();
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (tool_events_tx, tool_events_rx) = mpsc::unbounded_channel();
        let (skill_tools, skill_requests) = SkillTools::channel();
        let server = server_tools::decision::Decisions::new(
            config.server_tools.clone(),
            config.non_interactive,
        );
        let journal = Journal {
            sink: config.journal.take(),
            last_state: None,
        };
        let host = tool_host::HostSide::new(&policy, &tools);
        let live = host.policy_changes();
        let steer = steer::Steer::default();
        let queue = steer.queue.clone();
        let state = State {
            backend,
            tools,
            host,
            policy,
            config,
            ops: ops_rx,
            events: events_tx,
            tool_events_tx,
            tool_events: tool_events_rx,
            skill_requests,
            server,
            journal: Mutex::new(journal),
            queued: VecDeque::new(),
            conversation: None,
            leaf: None,
            pending: None,
            preamble_due: true,
            refresh_note: None,
            dirs: added_dirs::AddedDirs::default(),
            last_usage: None,
            compact_hold: None,
            compact_limited_warned: false,
            compact_failed_warned: false,
            last_plan: None,
            last_budget: None,
            budget_warned: [false; 2],
            user_context: Vec::new(),
            next_request_id: 0,
            title: None,
            title_by_user: false,
            partial: HashMap::new(),
            closing: false,
            steer,
            kept: HashSet::new(),
            informed: tokio::task::JoinSet::new(),
            shutdown: false,
        };
        EngineHandle {
            ops: ops_tx,
            events: events_rx,
            task: tokio::spawn(state.run()),
            skill_tools,
            policy: live,
            queue,
        }
    }
}

/// Unanswered tool calls of the assistant message `parent` (the leaf).
#[derive(Debug, Clone)]
struct Pending {
    parent: String,
    calls: Vec<ToolCall>,
    /// Results computed for some of `calls` in an earlier turn whose send failed (the edits and
    /// commands did run): they are sent when the calls are closed, not replaced by `rejected`.
    done: HashMap<String, ToolContent>,
    /// Restored from the journal on resume: the server may have closed them already (the
    /// journal can lag behind it), so a 4xx answer to their closing drops them.
    restored: bool,
}

/// Auto-compaction is held back after a compaction (see the module docs).
#[derive(Debug, Clone, Copy)]
struct CompactHold {
    /// Growth is measured from here: the context size the compaction started from, replaced by
    /// the first usage reported after it.
    base: u64,
    /// `base` is the first usage reported after the compaction.
    measured: bool,
    /// The lowest usage reported since the compaction: a check whose threshold is above it is
    /// released (the compaction did shrink the context under it).
    low: Option<u64>,
}

/// Why a turn stopped early.
#[derive(Debug)]
enum Stop {
    Interrupted,
    /// The user chose to stop the turn (the server-tool limit question): the pending calls are
    /// closed with this comment and the turn completes.
    Declined(Note),
    Api(ApiError),
}

impl From<ApiError> for Stop {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

#[derive(Debug, Default)]
struct TurnStats {
    denied: u32,
    executed: u32,
    /// The user answered "no" to going on at a limit.
    stopped: bool,
}

/// The journal sink and the last state written to it.
struct Journal {
    sink: Option<Box<dyn JournalSink>>,
    last_state: Option<SessionState>,
}

/// What [`State::race`] got first.
enum Step<T> {
    Op(Option<Op>),
    ToolEvent(Event),
    Question(tool_host::Asked),
    Done(T),
}

/// An allowed client call waiting to run.
struct Run {
    call_id: String,
    tool: Arc<dyn Tool>,
    args: Value,
    /// Read-only or [`Tool::parallel`]: runs in the concurrent batch.
    concurrent: bool,
    /// The user approved running it without the sandbox ([`Tool::escalation`]).
    unsandboxed: bool,
    /// The files an edit writes, for `/rewind`.
    changes: Vec<PathBuf>,
}

#[expect(clippy::struct_excessive_bools)] // gates: existing offender
struct State {
    backend: Arc<dyn Backend>,
    tools: ToolRegistry,
    /// What running tools ask for ([`tool_host`]).
    host: tool_host::HostSide,
    policy: PermissionPolicy,
    config: EngineConfig,
    ops: UnboundedReceiver<Op>,
    events: UnboundedSender<Event>,
    /// Tools emit into this channel ([`crate::tool::ToolContext::events`]); the engine forwards
    /// the events.
    tool_events_tx: UnboundedSender<Event>,
    tool_events: UnboundedReceiver<Event>,
    /// The `!tool(...)` calls of skills ([`skill_tools`]), served between turns.
    skill_requests: UnboundedReceiver<skill_tools::Request>,
    server: server_tools::decision::Decisions,
    /// A mutex only to write from `&self`; never contended.
    journal: Mutex<Journal>,
    /// Ops that arrived during a turn and wait for it to end.
    queued: VecDeque<Op>,
    conversation: Option<String>,
    leaf: Option<String>,
    pending: Option<Pending>,
    preamble_due: bool,
    /// What the next message says about a resume or a rewind, with the preamble or without it.
    refresh_note: Option<&'static str>,
    dirs: added_dirs::AddedDirs,
    /// `(context_tokens, max_context)` of the last [`Event::Usage`]; `None` after a compaction.
    last_usage: Option<(u64, u64)>,
    /// Set by a compaction; auto-compaction waits until it is released.
    compact_hold: Option<CompactHold>,
    /// The `compact_limited` / failure warning of an auto-compaction was given (this
    /// conversation).
    compact_limited_warned: bool,
    compact_failed_warned: bool,
    /// The last `PlanUpdated` (explanation, items) of this conversation.
    last_plan: Option<(Option<String>, Vec<PlanItem>)>,
    /// The last fetched budget.
    last_budget: Option<Budget>,
    /// The warning for the 5-hour / weekly limit was given in this session.
    budget_warned: [bool; 2],
    next_request_id: u64,
    /// The session title from the last `RenameChat` result or `/rename`.
    title: Option<String>,
    title_by_user: bool,
    /// Results of the calls being handled, by call id (kept on interrupt).
    partial: HashMap<String, ToolContent>,
    /// The turn has no tools ([`Op::Conclude`]).
    closing: bool,
    /// The user's messages for the running turn.
    steer: steer::Steer,
    /// Files whose content before this turn is kept ([`rewind`]).
    kept: HashSet<PathBuf>,
    /// Hooks nothing waits for.
    informed: tokio::task::JoinSet<()>,
    /// Results of the user's `!` commands, waiting for the next message ([`user_command`]).
    user_context: Vec<String>,
    shutdown: bool,
}

impl State {
    async fn run(mut self) {
        let resume = match self.config.resume.take() {
            Some(resume) => Some((self.check_resume(&resume.conversation_uuid).await, resume)),
            None => None,
        };
        let mut after_start = None;
        if let Some((check, resume)) = resume {
            match check {
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::AccessDenied) => {
                    let message = if e.kind() == ErrorKind::NotFound {
                        text::CONVERSATION_DELETED.to_owned()
                    } else {
                        text::conversation_unavailable(&e.to_string())
                    };
                    after_start = Some(Event::ResumeFailed {
                        conversation_uuid: resume.conversation_uuid,
                        kind: e.kind(),
                        message,
                    });
                }
                check => {
                    if let Err(e) = check {
                        after_start = Some(Event::Warning {
                            message: text::resume_unchecked(&e.to_string()),
                        });
                    }
                    self.apply_resume(resume);
                }
            }
        }
        for message in std::mem::take(&mut self.config.start_warnings) {
            self.warn(message);
        }
        self.emit(Event::SessionStarted {
            session_id: self.config.session_id.clone(),
            conversation_uuid: self.conversation.clone(),
            cwd: self.config.cwd.clone(),
        });
        if let Some(event) = after_start {
            self.emit(event);
        }
        self.session_started().await;
        while !self.shutdown {
            let op = match self.queued.pop_front() {
                // Journaled when it arrived.
                Some(op) => op,
                // Journaled by `next_op`, which also serves skill tool requests.
                None => match self.next_op().await {
                    Some(op) => op,
                    None => break,
                },
            };
            match op {
                Op::UserInput { text } => self.turn(text).await,
                Op::UserCommand { command } => self.user_command(&command).await,
                // Nothing is running: stale answers and interrupts are ignored.
                Op::Approval { .. } | Op::Interrupt | Op::FinishAgents => {}
                Op::AgentsAsk => self.agents_ask(),
                Op::AddDir { path } => self.add_dir(&path).await,
                Op::Conclude { text } => self.conclude(text).await,
                Op::Btw { text } => self.btw(&text).await,
                Op::Compact { instruction } => self.compact(&instruction).await,
                Op::SetMode { mode } => self.change_mode(mode),
                Op::NewConversation => self.forget_conversation(),
                Op::Rewind(request) => self.rewind(*request).await,
                Op::Rename { title } => self.rename(title).await,
                Op::Shutdown => self.shutdown = true,
            }
            self.sync_state();
        }
    }

    /// Asks the server whether the conversation of a resume still exists. An interrupt or a
    /// shutdown gives the check up (`Ok`: the conversation is kept; the next send will tell).
    async fn check_resume(&mut self, conversation: &str) -> Result<(), ApiError> {
        let backend = Arc::clone(&self.backend);
        let conversation = conversation.to_owned();
        self.race(async move { backend.get_conversation(&conversation).await })
            .await
            .unwrap_or(Ok(()))
    }

    fn apply_resume(&mut self, resume: ResumeState) {
        self.pending = match &resume.leaf_uuid {
            Some(leaf) if !resume.pending_calls.is_empty() => Some(Pending {
                parent: leaf.clone(),
                calls: resume
                    .pending_calls
                    .into_iter()
                    .map(|c| ToolCall {
                        id: c.id,
                        name: c.name,
                        arguments: String::new(),
                    })
                    .collect(),
                done: HashMap::new(),
                restored: true,
            }),
            _ => None,
        };
        self.conversation = Some(resume.conversation_uuid);
        self.leaf = resume.leaf_uuid;
        self.last_usage = resume.last_usage;
        self.title = resume.title;
        self.dirs.restore = resume.extra_dirs;
        self.title_by_user = resume.title_by_user;
        self.preamble_due = true;
        self.refresh_note = Some(model_text::RESUMED_NOTE);
        self.config.read_tracker.clear();
    }

    fn emit(&self, event: Event) {
        self.journal_write(|sink| sink.event(&event));
        self.sync_state();
        let _ = self.events.send(event);
    }

    /// Writes to the journal if it is on; the first error switches it off with one warning.
    fn journal_write(&self, write: impl FnOnce(&mut dyn JournalSink) -> std::io::Result<()>) {
        let mut journal = self.journal.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(sink) = journal.sink.as_mut() else {
            return;
        };
        if let Err(e) = write(sink.as_mut()) {
            journal.sink = None;
            drop(journal);
            let _ = self.events.send(Event::Warning {
                message: text::journal_failed(&e.to_string()),
            });
        }
    }

    fn session_state(&self) -> SessionState {
        SessionState {
            conversation_uuid: self.conversation.clone(),
            leaf_uuid: self.leaf.clone(),
            pending_calls: self.pending.as_ref().map_or_else(Vec::new, |p| {
                p.calls
                    .iter()
                    .map(|c| PendingCall {
                        id: c.id.clone(),
                        name: c.name.clone(),
                    })
                    .collect()
            }),
            preamble_due: self.preamble_due,
            mode: self.policy.mode(),
            title: self.title.clone(),
            extra_dirs: self.extra_dirs(),
        }
    }

    /// Writes the state line if the state changed since the last one.
    fn sync_state(&self) {
        let state = self.session_state();
        let mut journal = self.journal.lock().unwrap_or_else(PoisonError::into_inner);
        if journal.sink.is_none() || journal.last_state.as_ref() == Some(&state) {
            return;
        }
        drop(journal);
        self.journal_write(|sink| sink.state(&state));
        journal = self.journal.lock().unwrap_or_else(PoisonError::into_inner);
        if journal.sink.is_some() {
            journal.last_state = Some(state);
        }
    }

    /// Forwards the events tools emitted so far.
    fn forward_tool_events(&mut self) {
        while let Ok(event) = self.tool_events.try_recv() {
            self.on_tool_event(event);
        }
    }

    fn on_tool_event(&mut self, event: Event) {
        if let Event::PlanUpdated { explanation, items } = &event {
            self.last_plan = Some((explanation.clone(), items.clone()));
        }
        self.emit(event);
    }

    fn warn(&self, message: String) {
        self.emit(Event::Warning { message });
    }

    fn emit_error(&self, error: &ApiError) {
        self.emit(Event::Error {
            kind: error.kind(),
            message: error.to_string(),
        });
    }

    /// An op that arrived while a turn runs. `true`: stop the turn.
    fn on_op_in_turn(&mut self, op: Option<Op>) -> bool {
        if matches!(op, Some(Op::Rewind(_))) {
            self.warn(crate::rewind::text::REWIND_BUSY.to_owned());
            return false;
        }
        if let Some(op) = &op {
            self.record_op(op);
            self.answer_question(op);
        }
        match op {
            None | Some(Op::Shutdown) => {
                self.shutdown = true;
                true
            }
            Some(Op::Interrupt) => true,
            Some(Op::SetMode { mode }) => {
                self.change_mode(mode);
                self.sync_state();
                false
            }
            // Done by `answer_question`, or not the approval being waited for.
            Some(Op::Approval { .. } | Op::FinishAgents | Op::AgentsAsk) => false,
            Some(op) => {
                self.queued.push_back(op);
                false
            }
        }
    }

    /// Runs `fut` while serving ops; an interrupt drops `fut` and returns [`Stop::Interrupted`].
    /// Tool events and questions are forwarded meanwhile.
    async fn race<F: Future>(&mut self, fut: F) -> Result<F::Output, Stop> {
        let mut fut = std::pin::pin!(fut);
        loop {
            let step = tokio::select! {
                biased;
                op = self.ops.recv() => Step::Op(op),
                Some(event) = self.tool_events.recv() => Step::ToolEvent(event),
                asked = self.host.next() => Step::Question(asked),
                out = &mut fut => Step::Done(out),
            };
            match step {
                Step::Op(op) => {
                    if self.on_op_in_turn(op) {
                        self.forward_tool_events();
                        self.host.reset();
                        return Err(Stop::Interrupted);
                    }
                }
                Step::ToolEvent(event) => self.on_tool_event(event),
                Step::Question(asked) => self.show_question(asked),
                Step::Done(out) => {
                    self.forward_tool_events();
                    return Ok(out);
                }
            }
        }
    }

    async fn turn(&mut self, input: String) {
        self.emit(Event::TurnStarted);
        self.host.new_turn(&input);
        match self.budget_gate().await {
            Ok(Gate::Go) => {}
            Ok(Gate::Refused(message)) => {
                self.emit(Event::Error {
                    kind: ErrorKind::BudgetExceeded,
                    message,
                });
                return;
            }
            Ok(Gate::Declined) | Err(_) => {
                self.emit(Event::TurnInterrupted);
                return;
            }
        }
        // Only a turn that passed the budget gate is the user's message: the recap and the turn
        // count of the journal leave out inputs that were never sent.
        self.emit(Event::UserMessage {
            text: input.clone(),
        });
        let cancel = CancellationToken::new();
        let mut stats = TurnStats::default();
        let result = match self.run_turn(&input, &cancel, &mut stats).await {
            // Calls accepted earlier in the message become `rejected` there too.
            Err(Stop::Declined(note)) => self.close_pending(note).await,
            other => other,
        };
        cancel.cancel();
        self.server.reset();
        self.steer.put_back();
        self.turn_ended(&result).await;
        match result {
            Ok(()) | Err(Stop::Declined(_)) => {
                self.emit_budget().await;
                self.emit_status();
                self.emit(Event::TurnCompleted {
                    last_message_uuid: self.leaf.clone(),
                    denied_calls: stats.denied,
                    executed_calls: stats.executed,
                    stopped_by_user: stats.stopped,
                });
            }
            Err(Stop::Interrupted) => {
                // The turn ends as interrupted either way; calls that could not be closed stay
                // pending and are closed before the next input.
                if let Err(Stop::Api(e)) = self.close_pending(Note::Interrupted).await {
                    self.warn(text::close_failed(&e.to_string()));
                }
                self.emit(Event::TurnInterrupted);
            }
            Err(Stop::Api(e)) => self.emit_error(&e),
        }
        self.keep_partial_results();
    }

    /// Ends the turn's [`State::partial`]: results of calls that are still pending (their send
    /// failed) move into [`Pending::done`], the rest are dropped.
    fn keep_partial_results(&mut self) {
        let partial = std::mem::take(&mut self.partial);
        if let Some(pending) = &mut self.pending {
            for (call_id, content) in partial {
                if pending.calls.iter().any(|c| c.id == call_id) {
                    pending.done.insert(call_id, content);
                }
            }
        }
    }

    async fn run_turn(
        &mut self,
        input: &str,
        cancel: &CancellationToken,
        stats: &mut TurnStats,
    ) -> Result<(), Stop> {
        let conversation = match self.conversation.clone() {
            Some(c) => c,
            None => {
                let backend = Arc::clone(&self.backend);
                let params = self.conversation_params();
                let created = self
                    .race(async move { backend.create_conversation(&params).await })
                    .await??;
                self.conversation = Some(created.clone());
                self.leaf = None;
                self.pending = None;
                self.emit(Event::ConversationStarted {
                    conversation_uuid: created.clone(),
                });
                created
            }
        };
        if self.pending.is_some() {
            match self.close_pending(Note::NewInput).await {
                Err(Stop::Api(e))
                    if self.pending.as_ref().is_some_and(|p| p.restored) && already_closed(&e) =>
                {
                    self.pending = None;
                    self.partial.clear();
                    self.warn(text::restored_calls_dropped(&e.to_string()));
                }
                other => other?,
            }
        }
        if self.compact_due(self.config.compact.auto_threshold.get()) {
            self.auto_compact(&conversation).await?;
        }
        self.restore_dirs().await?;
        self.rewind_point(&conversation);
        self.send_user(&conversation, input, None).await?;

        let max_rounds = self.max_rounds();
        let mut rounds = 0u32;
        while let Some(pending) = self.pending.clone() {
            if rounds >= max_rounds {
                let go_on = if self.config.non_interactive {
                    self.warn(text::round_limit(max_rounds));
                    false
                } else {
                    let decision = self
                        .ask(
                            None,
                            ToolQuestion {
                                reason: Some(text::round_limit(max_rounds)),
                                ..ToolQuestion::new(
                                    ApprovalKind::ContinueTurn,
                                    max_rounds.to_string(),
                                )
                            },
                        )
                        .await?;
                    decision.allows()
                };
                if !go_on {
                    stats.stopped = !self.config.non_interactive;
                    self.partial.clear();
                    self.close_pending(Note::RoundLimit).await?;
                    return Ok(());
                }
                rounds = 0;
            }
            let results = self.handle_calls(&pending.calls, cancel, stats).await?;
            self.answer_calls(&conversation, pending.parent, results)
                .await?;
            rounds += 1;
            // The leaf is now an assistant message with unanswered calls. Compacting there is
            // safe: the server answers `compact_finished` and then takes the `role: tool` answer
            // under the same parent (probe of 18.12, `docs/NAPARNIK_API.md` §9, "Сжатие при
            // неотвеченном вызове").
            let in_turn = IN_TURN_COMPACT_THRESHOLD.max(self.config.compact.auto_threshold.get());
            if self.pending.is_some() && self.compact_due(in_turn) {
                self.auto_compact(&conversation).await?;
            }
        }
        Ok(())
    }

    /// Auto-compaction is on, the last usage reached `threshold` of the context, and the last
    /// compaction does not hold this check back: since it, a usage report was below `threshold`
    /// (the hold is released by growth in [`Self::update_compact_hold`]).
    fn compact_due(&self, threshold: f64) -> bool {
        self.config.compact.auto
            && self.last_usage.is_some_and(|(used, max)| {
                reaches(used, max, threshold)
                    && self.compact_hold.as_ref().is_none_or(|hold| {
                        hold.low.is_some_and(|low| !reaches(low, max, threshold))
                    })
            })
    }

    /// A usage report releases the hold of the last compaction when the context grew by
    /// [`COMPACT_REGROWTH`] of `max` since the compaction; otherwise it is remembered as the
    /// lowest usage since the compaction, for [`Self::compact_due`].
    fn update_compact_hold(&mut self, used: u64, max: u64) {
        let Some(hold) = &mut self.compact_hold else {
            return;
        };
        let regrowth = u128::from(max) * threshold_permille(COMPACT_REGROWTH) / 1000;
        if u128::from(used) >= u128::from(hold.base) + regrowth {
            self.compact_hold = None;
            return;
        }
        if !hold.measured {
            hold.base = used;
            hold.measured = true;
        }
        hold.low = Some(hold.low.map_or(used, |low| low.min(used)));
    }

    /// A failed auto-compaction is a warning (once per conversation); the turn goes on.
    async fn auto_compact(&mut self, conversation: &str) -> Result<(), Stop> {
        match self.compact_now(conversation, "").await {
            Ok(limited) => {
                if limited && !self.compact_limited_warned {
                    self.compact_limited_warned = true;
                    self.warn(text::COMPACT_LIMITED.to_owned());
                }
                Ok(())
            }
            Err(Stop::Api(e)) => {
                self.last_usage = None;
                if !self.compact_failed_warned {
                    self.compact_failed_warned = true;
                    self.warn(text::auto_compact_failed(&e.to_string()));
                }
                Ok(())
            }
            Err(stop) => Err(stop),
        }
    }

    /// Sends `message` and reads its stream to the end, updating the leaf and the pending calls.
    async fn exchange(
        &mut self,
        conversation: &str,
        message: OutgoingMessage,
        interruptible: bool,
    ) -> Result<(), Stop> {
        let is_user = message.role == Role::User;
        let send = send_with_retry(
            Arc::clone(&self.backend),
            Arc::clone(&self.config.sleep),
            conversation.to_owned(),
            message,
        );
        let mut stream = if interruptible {
            self.race(send).await??
        } else {
            send.await?
        };
        // The server took the message: it answers the pending calls (or follows their closing).
        // Saved at once, so a kill while the model thinks does not leave stale pending calls.
        self.pending = None;
        if is_user {
            self.preamble_due = false;
            self.refresh_note = None;
            self.prefix_taken();
            self.config.background.message_arrived();
            self.user_context.clear();
            self.steered();
        }
        self.sync_state();
        loop {
            let item = if interruptible {
                self.race(stream.next()).await?
            } else {
                stream.next().await
            };
            match item {
                None => {
                    self.sync_state();
                    return Ok(());
                }
                Some(Ok(event)) => self.on_stream_event(self.tools.with_real_names(event)),
                Some(Err(ApiError::Decode { message })) => self.warn(message),
                Some(Err(e)) => return Err(e.into()),
            }
        }
    }

    fn on_stream_event(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::Echo { uuid, .. } => {
                self.leaf = Some(uuid);
                self.pending = None;
                self.sync_state();
            }
            StreamEvent::ToolMessage {
                uuid,
                tool_call_id,
                name,
                status,
                content,
                structured_content,
                ..
            } => {
                let call_id = tool_call_id.unwrap_or_default();
                let name = name
                    .or_else(|| {
                        self.pending
                            .as_ref()
                            .and_then(|p| p.calls.iter().find(|c| c.id == call_id))
                            .map(|c| c.name.clone())
                    })
                    .unwrap_or_default();
                let ok = status.as_deref().is_none_or(|s| s == "ok");
                self.server_renamed(ok, &name, content.as_deref(), structured_content.as_deref());
                self.leaf = Some(uuid);
                self.pending = None;
                self.sync_state();
                self.emit(Event::ServerToolResult {
                    summary: server_tools::result_summary(&name, content.as_deref()),
                    call_id,
                    name,
                    status: if ok {
                        CallStatus::Ok
                    } else {
                        CallStatus::Error
                    },
                });
            }
            StreamEvent::TextDelta { text, .. } => self.emit(Event::TextDelta { text }),
            StreamEvent::ReasoningDelta { text, .. } => self.emit(Event::ReasoningDelta { text }),
            StreamEvent::ServerToolProgress { name, .. } => self.emit(Event::ServerToolProgress {
                name: name.unwrap_or_default(),
            }),
            StreamEvent::AssistantMessage(m) => {
                self.leaf = Some(m.uuid.clone());
                self.pending = (!m.tool_calls.is_empty()).then(|| Pending {
                    parent: m.uuid.clone(),
                    calls: m.tool_calls.clone(),
                    done: HashMap::new(),
                    restored: false,
                });
                if let Some(usage) = &m.usage {
                    let (used, max) = (
                        usage.total_tokens.unwrap_or(0),
                        m.max_context_length.unwrap_or(0),
                    );
                    self.last_usage = Some((used, max));
                    self.update_compact_hold(used, max);
                    self.emit(Event::usage(usage, m.max_context_length));
                }
                self.emit(Event::AssistantMessage {
                    uuid: m.uuid,
                    text: m.text,
                    tool_calls: m
                        .tool_calls
                        .into_iter()
                        .map(|c| ToolCallInfo {
                            id: c.id,
                            name: c.name,
                            arguments: c.arguments,
                        })
                        .collect(),
                });
            }
            StreamEvent::AssistantStarted { .. }
            | StreamEvent::ToolCallDelta { .. }
            | StreamEvent::StreamError { .. } => {}
        }
    }

    /// Decides, asks about and runs the calls of one assistant message; returns the results in
    /// call order.
    async fn handle_calls(
        &mut self,
        calls: &[ToolCall],
        cancel: &CancellationToken,
        stats: &mut TurnStats,
    ) -> Result<Vec<ToolContent>, Stop> {
        self.partial.clear();
        self.host.reset();
        if self.closing {
            self.refuse_calls(calls, stats);
            return Ok(self.results(calls));
        }
        let ctx = self.tool_context(cancel.clone());
        let mut runs = Vec::new();
        for call in calls {
            match self.tools.get(&call.name) {
                Some(tool) => {
                    if let Some(run) = self.decide_client(call, tool, &ctx, stats).await? {
                        runs.push(run);
                    }
                }
                None => self.decide_server(call, stats).await?,
            }
        }

        let (parallel, sequential): (Vec<Run>, Vec<Run>) =
            runs.into_iter().partition(|r| r.concurrent);
        let batch = futures_util::stream::iter(parallel.into_iter().map(|run| {
            let mut ctx = ctx.for_call(&run.call_id);
            ctx.unsandboxed = run.unsandboxed;
            async move {
                let output = run.tool.run(run.args, &ctx).await;
                (run.call_id, output)
            }
        }))
        .buffer_unordered(MAX_PARALLEL_READS);
        let mut batch = std::pin::pin!(batch);
        loop {
            match self.race(batch.next()).await {
                Ok(Some((call_id, output))) => self.finish_run(&call_id, output, stats),
                Ok(None) => break,
                Err(stop) => {
                    cancel.cancel();
                    return Err(stop);
                }
            }
        }
        for run in sequential {
            let tool = Arc::clone(&run.tool);
            let mut run_ctx = ctx.for_call(&run.call_id);
            run_ctx.unsandboxed = run.unsandboxed;
            self.keep_before(&run.changes).await;
            match self.race(tool.run(run.args, &run_ctx)).await {
                Ok(output) => {
                    self.note_after(&run.changes).await;
                    self.finish_run(&run.call_id, output, stats);
                }
                Err(stop) => {
                    cancel.cancel();
                    return Err(stop);
                }
            }
        }

        Ok(self.results(calls))
    }

    /// The results of `calls` in their order.
    fn results(&self, calls: &[ToolCall]) -> Vec<ToolContent> {
        let interrupted = |call: &ToolCall| ToolContent {
            tool_call_id: call.id.clone(),
            status: ToolStatus::Rejected,
            content: Some(Note::Interrupted.model().to_owned()),
        };
        let result = |call: &ToolCall| self.partial.get(&call.id).cloned();
        calls
            .iter()
            .map(|call| result(call).unwrap_or_else(|| interrupted(call)))
            .collect()
    }

    /// Emits an approval request and waits for its answer (other ops are served meanwhile).
    async fn ask(
        &mut self,
        call_id: Option<String>,
        question: ToolQuestion,
    ) -> Result<Decision, Stop> {
        let id = self.emit_question(call_id, question);
        loop {
            match self.ops.recv().await {
                Some(Op::Approval {
                    request_id,
                    decision,
                }) if request_id == id => {
                    self.record_op(&Op::Approval {
                        request_id,
                        decision: decision.clone(),
                    });
                    self.server.reset();
                    return Ok(decision);
                }
                other => {
                    if self.on_op_in_turn(other) {
                        return Err(Stop::Interrupted);
                    }
                }
            }
        }
    }

    fn accept(&mut self, call_id: &str, stats: &mut TurnStats) {
        stats.executed += 1;
        self.finish(call_id, ToolStatus::Accepted, None, (None, false));
    }

    /// Refuses a call: `model` goes into the result, `screen` into the preview line.
    fn reject(&mut self, call_id: &str, (model, screen): (String, String), stats: &mut TurnStats) {
        stats.denied += 1;
        let screen = (Some(screen), false);
        self.finish(call_id, ToolStatus::Rejected, Some(model), screen);
    }

    /// Fetches the budget for [`Event::Budget`]; a failure, a timeout or an interrupt is silent.
    async fn emit_budget(&mut self) {
        if let Ok(Some(budget)) = self.fetch_budget().await {
            self.on_budget(budget);
        }
    }

    /// The budget within [`BUDGET_TIMEOUT`]; `None` if it failed or timed out.
    async fn fetch_budget(&mut self) -> Result<Option<Budget>, Stop> {
        let backend = Arc::clone(&self.backend);
        let fetch = tokio::time::timeout(BUDGET_TIMEOUT, async move { backend.budget().await });
        Ok(match self.race(fetch).await? {
            Ok(Ok(budget)) => Some(budget),
            _ => None,
        })
    }

    /// Emits [`Event::Budget`] and the warnings for limits that reached `warn_percent`.
    fn on_budget(&mut self, budget: Budget) {
        let used = |l: &Option<BudgetLimit>| l.as_ref().map_or(0.0, |l| l.used_percent);
        self.emit(Event::Budget {
            sliding_5h_percent: used(&budget.limits.sliding_5h),
            weekly_percent: used(&budget.limits.weekly),
        });
        let warn = f64::from(self.config.budget.warn_percent.get());
        for (i, (name, limit)) in budget_limits(&budget).into_iter().enumerate() {
            if let Some(limit) = limit
                && limit.used_percent >= warn
                && !self.budget_warned[i]
            {
                self.budget_warned[i] = true;
                self.warn(text::budget_warning(name, limit, &self.config.time_zone));
            }
        }
        self.last_budget = Some(budget);
    }

    /// Whether the turn may start: the stop threshold of the budget (see the module docs).
    async fn budget_gate(&mut self) -> Result<Gate, Stop> {
        if self.config.ignore_budget || self.closing {
            return Ok(Gate::Go);
        }
        if self.last_budget.is_none()
            && self.config.prefetch_budget
            && let Some(budget) = self.fetch_budget().await?
        {
            self.on_budget(budget);
        }
        let stop = f64::from(self.config.budget.stop_percent.get());
        let over: Vec<(&'static str, BudgetLimit)> = self
            .last_budget
            .as_ref()
            .map(|b| {
                budget_limits(b)
                    .into_iter()
                    .filter_map(|(name, l)| {
                        l.filter(|l| l.used_percent >= stop)
                            .map(|l| (name, l.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if over.is_empty() {
            return Ok(Gate::Go);
        }
        let message = text::budget_stop(&over, &self.config.time_zone);
        if self.config.non_interactive {
            return Ok(Gate::Refused(message));
        }
        let decision = self
            .ask(
                None,
                ToolQuestion {
                    reason: Some(message),
                    ..ToolQuestion::new(ApprovalKind::ContinueTurn, text::budget_summary(&over))
                },
            )
            .await?;
        Ok(if decision.allows() {
            Gate::Go
        } else {
            Gate::Declined
        })
    }

    /// [`Event::Status`] for the status line.
    fn emit_status(&self) {
        let used = |l: Option<&BudgetLimit>| l.map(|l| l.used_percent);
        let limits = self.last_budget.as_ref().map(|b| &b.limits);
        self.emit(Event::Status {
            context_percent: self
                .last_usage
                .filter(|(_, max)| *max > 0)
                .map(|(tokens, max)| tokens as f64 * 100.0 / max as f64),
            sliding_5h_percent: used(limits.and_then(|l| l.sliding_5h.as_ref())),
            weekly_percent: used(limits.and_then(|l| l.weekly.as_ref())),
            mode: self.policy.mode(),
        });
    }

    async fn compact(&mut self, instruction: &str) {
        let Some(conversation) = self.conversation.clone() else {
            self.warn(text::NOTHING_TO_COMPACT.to_owned());
            return;
        };
        match self.compact_now(&conversation, instruction).await {
            Ok(limited) => {
                if limited {
                    self.warn(text::COMPACT_LIMITED.to_owned());
                }
            }
            Err(Stop::Interrupted | Stop::Declined(_)) => {
                self.warn(text::COMPACT_INTERRUPTED.to_owned());
            }
            Err(Stop::Api(e)) => self.emit_error(&e),
        }
    }

    /// Compacts the server conversation and emits [`Event::Compacted`]; `Ok(true)`: the status
    /// was `compact_limited` (the caller warns). Whatever the outcome, auto-compaction is held
    /// back afterwards. The leaf does not change (`docs/NAPARNIK_API.md` §9).
    async fn compact_now(&mut self, conversation: &str, instruction: &str) -> Result<bool, Stop> {
        let started = self.last_usage.map_or(0, |(used, _)| used);
        let backend = Arc::clone(&self.backend);
        let conversation = conversation.to_owned();
        let instruction = instruction.to_owned();
        let compact = async move { backend.compact(&conversation, &instruction).await };
        let answer = self.race(compact).await;
        self.compact_hold = Some(CompactHold {
            base: started,
            measured: false,
            low: None,
        });
        if answer.is_err() {
            // The server may have compacted already: refresh as after a compaction.
            self.after_compaction();
        }
        let status = answer??;
        self.after_compaction();
        let status = match status {
            naparnik_api::CompactStatus::Finished => "compact_finished".to_owned(),
            naparnik_api::CompactStatus::Limited => "compact_limited".to_owned(),
            naparnik_api::CompactStatus::Other(s) => s,
        };
        let limited = status == "compact_limited";
        self.emit(Event::Compacted { status });
        Ok(limited)
    }
}

/// `send`, repeated once after [`CONFLICT_RETRY_DELAY`] when the server answers 409 `conflict`.
async fn send_with_retry(
    backend: Arc<dyn Backend>,
    sleep: SleepFn,
    conversation: String,
    message: OutgoingMessage,
) -> Result<EventStream, ApiError> {
    match backend.send(&conversation, &message).await {
        Err(e) if e.kind() == ErrorKind::Conflict => {
            sleep(CONFLICT_RETRY_DELAY).await;
            backend.send(&conversation, &message).await
        }
        other => other,
    }
}

/// A 4xx answer that says the request itself was not accepted (not the key, the budget, the
/// access or the rate): for the closing of restored calls it means they were closed already.
fn already_closed(error: &ApiError) -> bool {
    matches!(
        error,
        ApiError::Http {
            status: 400..=499,
            ..
        }
    ) && !matches!(
        error.kind(),
        ErrorKind::Unauthorized
            | ErrorKind::BudgetExceeded
            | ErrorKind::NoActiveTariff
            | ErrorKind::AccessDenied
            | ErrorKind::RateLimited
    )
}

/// What [`State::budget_gate`] decided.
enum Gate {
    Go,
    /// Without an interface: the turn ends with this `BudgetExceeded` error.
    Refused(String),
    /// The user did not continue.
    Declined,
}

/// The limits of a budget with their names for the user, in a fixed order (5 hours, week).
fn budget_limits(budget: &Budget) -> [(&'static str, Option<&BudgetLimit>); 2] {
    [
        (text::LIMIT_5H, budget.limits.sliding_5h.as_ref()),
        (text::LIMIT_WEEK, budget.limits.weekly.as_ref()),
    ]
}

/// `used` reached `threshold` of a known context size `max`.
fn reaches(used: u64, max: u64, threshold: f64) -> bool {
    max > 0 && u128::from(used) * 1000 >= u128::from(max) * threshold_permille(threshold)
}

/// A share of the context in thousandths, for exact integer comparisons.
fn threshold_permille(threshold: f64) -> u128 {
    // `Ratio` keeps thresholds in (0, 1]; the cast cannot truncate.
    (threshold * 1000.0).round().clamp(0.0, 1000.0) as u128
}

/// The name and the beginning of the arguments of a server call.
fn server_summary(call: &ToolCall) -> String {
    server_tools::call_summary(&call.name, &call.arguments)
}

fn call_status(status: ToolStatus) -> CallStatus {
    match status {
        ToolStatus::Ok => CallStatus::Ok,
        ToolStatus::Error => CallStatus::Error,
        ToolStatus::Timeout => CallStatus::Timeout,
        ToolStatus::Rejected | ToolStatus::Ignored => CallStatus::Rejected,
        ToolStatus::Accepted => CallStatus::Accepted,
    }
}

fn preview(text: &str) -> String {
    match text.char_indices().nth(PREVIEW_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::client_call::parse_arguments;
    use super::*;

    #[test]
    fn empty_arguments_are_an_empty_object() {
        assert_eq!(parse_arguments("  ").unwrap(), serde_json::json!({}));
        assert_eq!(
            parse_arguments(r#"{"a":1}"#).unwrap(),
            serde_json::json!({"a": 1})
        );
        assert!(parse_arguments("{oops").is_err());
    }

    #[test]
    fn preview_keeps_the_beginning() {
        assert_eq!(preview("short"), "short");
        let long = "ж".repeat(PREVIEW_CHARS + 10);
        let cut = preview(&long);
        assert_eq!(cut.chars().count(), PREVIEW_CHARS + 1);
        assert!(cut.ends_with('…'));
    }
}
