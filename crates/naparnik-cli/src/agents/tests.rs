//! `run_agent` in a real parent engine; the server is [`Fake`], which answers each conversation
//! by the text of its first message, so agents may run in any order.

#![cfg(test)]

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use async_trait::async_trait;
use futures_util::StreamExt as _;
use naparnik_api::{
    ApiError, AssistantMessage, Budget, BudgetLimit, BudgetLimits, CompactStatus, ContextTokens,
    ConversationMessage, ConversationParams, EchoRole, EventStream, OutgoingContent,
    OutgoingMessage, StreamEvent, ToolCall, ToolContent, ToolStatus,
};
use naparnik_core::backend::Backend;
use naparnik_core::config::{AgentConsent, PermissionMode, PermissionRules};
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle};
use naparnik_core::permissions::{Confirmations, PermissionPolicy};
use naparnik_core::protocol::{AgentQuestion, ApprovalKind, Decision, Event, Op, Risk};
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::workmate::Catalog;
use serde_json::json;

use super::*;

mod code;
mod elsewhere;
mod files;
mod litter;
mod modes;
mod outputs;
mod questions;
mod reads;
mod run;
mod submodules;
pub(super) mod support;

const PARENT: &str = "PARENT-INPUT";
/// How long a test waits for the engine.
const WAIT: Duration = Duration::from_secs(20);
/// How long a code-agent test waits for the engine. Its work is real Git: making a copy, saving a
/// patch and removing the copy are a dozen processes, and every test of the process takes the one
/// `worktree::REGISTRATIONS` lock, so a test waits while another test's Git runs. One Git call of
/// the program may take up to 120 s of its own (`naparnik_tools::worktree::git`), and a silence
/// between two events of a code agent covers several of them, so [`WAIT`] is not enough for it on a
/// loaded Windows runner.
const GIT_WAIT: Duration = Duration::from_secs(120);

#[test]
fn a_copy_refusal_shows_the_included_file_and_the_checked_path() {
    use naparnik_tools::git_settings::SettingsError;
    use naparnik_tools::worktree::Error;

    let error = Error::Settings(SettingsError::UnknownIncludeDisk {
        file: format!("~/{}shared.cfg", "other/".repeat(30)),
        path: format!("{}storage", "store/".repeat(30)).into(),
    });
    let shown = tool::no_copy(&error).display.unwrap();
    for part in ["include", "shared.cfg", "storage"] {
        assert!(shown.contains(part), "{shown}");
    }
}

enum Reply {
    /// The text and the calls `(id, tool, arguments)` of an assistant message.
    Say(String, Vec<(String, String, String)>),
    /// The same as `Say` without calls, once the gate opens.
    Held(Arc<Semaphore>, String),
    /// Send these events, then leave the stream open.
    HangAfter(Vec<StreamEvent>),
    Hang,
    Fail,
    /// Fail the stream with a 429 that asks for a long wait (`Retry-After: 300`).
    RateLimited,
}

fn say(text: &str) -> Reply {
    Reply::Say(text.to_owned(), Vec::new())
}

fn call(id: &str, tool: &str, args: &serde_json::Value) -> (String, String, String) {
    (id.to_owned(), tool.to_owned(), args.to_string())
}

fn read(id: &str, path: &str) -> Reply {
    Reply::Say(
        String::new(),
        vec![call(id, "read_file", &json!({"path": path}))],
    )
}

fn agent(id: &str, task: &str) -> (String, String, String) {
    let args = json!({"title": format!("T-{task}"), "task": task, "role": "research"});
    call(id, "run_agent", &args)
}

#[derive(Default)]
struct Server {
    replies: HashMap<String, VecDeque<Reply>>,
    /// Conversation -> the key of its replies.
    keys: HashMap<String, String>,
    created: usize,
    deleted: Vec<String>,
    /// `(key, message)`, closing messages (`no_generate`) left out.
    sent: Vec<(String, OutgoingMessage)>,
}

struct Fake {
    server: Mutex<Server>,
    used_percent: f64,
    create_delay: Duration,
    stalled_close: Option<Arc<tokio::sync::Notify>>,
    /// Hold the budget request after this many messages have gone to the server.
    stall_budget_after: Option<(usize, Arc<tokio::sync::Notify>)>,
    /// End this send (counting from 1) without an event or a stream error.
    empty_reply: Option<usize>,
    delete_fails: bool,
    /// A clone lives in every unfinished answer.
    open: Arc<()>,
}

impl Fake {
    fn new(replies: Vec<(&str, Vec<Reply>)>) -> Self {
        let replies = replies
            .into_iter()
            .map(|(key, replies)| (key.to_owned(), replies.into()))
            .collect();
        Self {
            server: Mutex::new(Server {
                replies,
                ..Server::default()
            }),
            used_percent: 1.0,
            create_delay: Duration::ZERO,
            stalled_close: None,
            stall_budget_after: None,
            empty_reply: None,
            delete_fails: false,
            open: Arc::new(()),
        }
    }

    fn server(&self) -> std::sync::MutexGuard<'_, Server> {
        self.server.lock().unwrap()
    }

    fn sent(&self, key: &str) -> Vec<OutgoingMessage> {
        let server = self.server();
        let of_key = server.sent.iter().filter(|(k, _)| k == key);
        of_key.map(|(_, message)| message.clone()).collect()
    }

    /// The results message `n` of the conversation `key` (0: the first after the input).
    fn results(&self, key: &str, n: usize) -> Vec<ToolContent> {
        match &self.sent(key)[n + 1].content {
            OutgoingContent::ToolResults(results) => results.clone(),
            OutgoingContent::Text(text) => panic!("not results: {text}"),
        }
    }
}

fn http(status: u16) -> ApiError {
    ApiError::Http {
        status,
        error_type: None,
        message: "scripted failure".into(),
        retry_after: None,
    }
}

/// A rate-limited answer that asks for a long wait: the wait is data, the message is the server's.
fn limited() -> ApiError {
    ApiError::Http {
        status: 429,
        error_type: Some("rate_limit_exceeded".into()),
        message: "Too many requests".into(),
        retry_after: Some(Duration::from_secs(300)),
    }
}

fn answer(uuid: &str, text: String, calls: Vec<(String, String, String)>) -> StreamEvent {
    StreamEvent::AssistantMessage(AssistantMessage {
        uuid: uuid.to_owned(),
        parent_uuid: None,
        text,
        reasoning: String::new(),
        tool_calls: calls
            .into_iter()
            .map(|(id, name, arguments)| ToolCall {
                id,
                name,
                arguments,
            })
            .collect(),
        finish_reason: None,
        usage: None,
        max_context_length: None,
        streamed_text: String::new(),
    })
}

/// A user message has one echo. Each client result has its own, including on closing.
fn echoes(uuid: &str, message: &OutgoingMessage) -> EventStream {
    let mut parent = message.parent_uuid.clone();
    let mut events = Vec::new();
    match &message.content {
        OutgoingContent::Text(_) => events.push(Ok(StreamEvent::Echo {
            uuid: format!("{uuid}-echo"),
            parent_uuid: parent,
            role: EchoRole::User,
            tool_call_id: None,
            status: None,
        })),
        OutgoingContent::ToolResults(results) => {
            for result in results {
                if result.status == ToolStatus::Accepted {
                    continue;
                }
                let id = format!("{uuid}-echo-{}", events.len());
                events.push(Ok(StreamEvent::Echo {
                    uuid: id.clone(),
                    parent_uuid: parent,
                    role: EchoRole::Tool,
                    tool_call_id: Some(result.tool_call_id.clone()),
                    status: Some(json!(result.status).as_str().unwrap().to_owned()),
                }));
                parent = Some(id);
            }
        }
    }
    futures_util::stream::iter(events).boxed()
}

#[async_trait]
impl Backend for Fake {
    async fn create_conversation(&self, _: &ConversationParams) -> Result<String, ApiError> {
        let uuid = {
            let mut server = self.server();
            server.created += 1;
            format!("conv-{}", server.created)
        };
        tokio::time::sleep(self.create_delay).await;
        Ok(uuid)
    }

    async fn send(&self, conv: &str, message: &OutgoingMessage) -> Result<EventStream, ApiError> {
        if message.no_generate {
            if let Some(started) = &self.stalled_close {
                started.notify_one();
                return std::future::pending().await;
            }
            let close = format!("{conv}-close-{}", self.server().sent.len());
            return Ok(echoes(&close, message));
        }
        let mut server = self.server();
        if let OutgoingContent::Text(text) = &message.content
            && !server.keys.contains_key(conv)
        {
            let key = server.replies.keys().find(|key| text.contains(*key));
            let key = key.expect("no replies for the message").clone();
            server.keys.insert(conv.to_owned(), key);
        }
        let key = server.keys[conv].clone();
        server.sent.push((key.clone(), message.clone()));
        if self.empty_reply == Some(server.sent.len()) {
            return Ok(futures_util::stream::empty().boxed());
        }
        let uuid = format!("{conv}-m{}", server.sent.len());
        let echo = echoes(&uuid, message);
        let open = Arc::clone(&self.open);
        let mut reply = server.replies.get_mut(&key).unwrap().pop_front();
        let echo = if let Some(Reply::HangAfter(events)) = &mut reply {
            let events = std::mem::take(events).into_iter().map(Ok);
            echo.chain(futures_util::stream::iter(events)).boxed()
        } else {
            echo
        };
        let last = async move {
            let event = match reply.expect("no more replies") {
                Reply::Say(text, calls) => answer(&uuid, text, calls),
                Reply::Held(gate, text) => {
                    let _open = gate.acquire().await;
                    answer(&uuid, text, Vec::new())
                }
                Reply::Hang | Reply::HangAfter(_) => std::future::pending().await,
                Reply::Fail => return Err(http(500)),
                Reply::RateLimited => return Err(limited()),
            };
            drop(open);
            Ok(event)
        };
        Ok(echo.chain(futures_util::stream::once(last)).boxed())
    }

    async fn budget(&self) -> Result<Budget, ApiError> {
        let sent = self.server().sent.len();
        if let Some((after, started)) = &self.stall_budget_after
            && sent == *after
        {
            started.notify_one();
            return std::future::pending().await;
        }
        Ok(Budget {
            limits: BudgetLimits {
                sliding_5h: Some(BudgetLimit {
                    used_percent: self.used_percent,
                    resets_at: None,
                }),
                weekly: None,
            },
        })
    }

    async fn compact(&self, _: &str, _: &str) -> Result<CompactStatus, ApiError> {
        Err(http(500))
    }

    async fn context_tokens(&self, _: &str) -> Result<Option<ContextTokens>, ApiError> {
        Err(http(500))
    }

    async fn delete_conversation(&self, conversation: &str) -> Result<(), ApiError> {
        self.server().deleted.push(conversation.to_owned());
        if self.delete_fails {
            Err(http(500))
        } else {
            Ok(())
        }
    }

    async fn get_conversation(&self, _: &str) -> Result<Vec<ConversationMessage>, ApiError> {
        Ok(Vec::new())
    }
}

/// `<tmp>/proj` with `src/a.rs` (two lines), `<tmp>/outside.txt` next to it.
fn project() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("proj/src")).unwrap();
    std::fs::write(tmp.path().join("proj/src/a.rs"), "one\ntwo\n").unwrap();
    std::fs::write(tmp.path().join("outside.txt"), "x\n").unwrap();
    tmp
}

struct Session {
    engine: EngineHandle,
    fake: Arc<Fake>,
    agents: Agents,
    tmp: tempfile::TempDir,
}

struct Options {
    mode: PermissionMode,
    confirmations: Confirmations,
    max_rounds: Option<u32>,
    max_output: usize,
    rules: PermissionRules,
    /// Saved by an earlier session.
    consent: Option<AgentConsent>,
    /// The command sandbox of this OS for the code agents; off by default.
    sandboxed: bool,
    /// The command sandbox of a code agent cannot be prepared.
    broken_sandbox: bool,
    /// The session's own command sandbox.
    sandbox: Arc<CommandSandbox>,
    hooks: naparnik_tools::Hooks,
    /// The settings directory is that of the data, as on macOS and Windows.
    one_dir: bool,
    /// Agents from files of the project: the name and the header besides the description.
    agents: Vec<(&'static str, &'static str)>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: PermissionMode::FullAuto,
            confirmations: Confirmations::Normal,
            max_rounds: None,
            max_output: 30_000,
            rules: PermissionRules::default(),
            consent: None,
            sandboxed: false,
            broken_sandbox: false,
            sandbox: Arc::new(CommandSandbox::off()),
            hooks: naparnik_tools::Hooks::default(),
            one_dir: false,
            agents: Vec::new(),
        }
    }
}

impl Options {
    /// The protected settings directory of the session.
    fn settings_dir(&self, tmp: &std::path::Path) -> std::path::PathBuf {
        tmp.join(if self.one_dir { "data" } else { "config" })
    }
}

/// The options of a session that asks about every command and edit.
fn asking() -> Options {
    Options {
        mode: PermissionMode::Ask,
        ..Options::default()
    }
}

impl Session {
    /// An engine with `run_agent` that got the input [`PARENT`].
    fn start(fake: Fake, options: &Options) -> Self {
        Self::start_in(project(), fake, options)
    }

    fn start_in(tmp: tempfile::TempDir, fake: Fake, options: &Options) -> Self {
        Self::start_configured(tmp, fake, options, |_| {})
    }

    fn start_configured(
        tmp: tempfile::TempDir,
        fake: Fake,
        options: &Options,
        configure: impl FnOnce(&mut EngineConfig),
    ) -> Self {
        let root = tmp.path().join("proj");
        let fake = Arc::new(fake);
        let backend: Arc<dyn Backend> = fake.clone();
        let mut config = EngineConfig::new(root.clone(), root.clone());
        config.limits.max_output_chars = options.max_output;
        config.sandbox = Arc::clone(&options.sandbox);
        configure(&mut config);
        let place = naparnik_core::rules::Place {
            project_root: root.clone(),
            cwd: root.clone(),
            protected: vec![options.settings_dir(tmp.path())],
            ..Default::default()
        };
        let is_broken = options.broken_sandbox;
        let host = AgentHost {
            backend: Arc::clone(&backend),
            conversation: ConversationParams::default(),
            onec_roots: Vec::new(),
            rules: Arc::new(naparnik_core::rules::Rules::open(place).0),
            workmate: files::catalog(&root, &options.agents),
            reply_language: naparnik_core::config::ReplyLanguage::default(),
            compact: config.compact,
            budget: config.budget,
            max_rounds: options.max_rounds,
            server_tools: config.server_tools.clone(),
            checks: Arc::new(naparnik_tools::Checks::new(&[], false).unwrap()),
            checks_run: false,
            hooks: Arc::new(options.hooks.clone()),
            sandbox: if options.sandboxed {
                code::real_sandbox(&options.settings_dir(tmp.path()), tmp.path())
            } else {
                Box::new(move |_, _| {
                    assert!(!is_broken, "no sandbox for the agent");
                    Arc::new(CommandSandbox::off())
                })
            },
            store: Arc::new(store::Store::new(
                &tmp.path().join("data"),
                code::SESSION,
                &root,
                &root,
                Arc::clone(&options.sandbox),
            )),
        };
        let agents = Agents::new();
        let mut tools = ToolRegistry::new();
        agents.register(&mut tools, host).unwrap();
        let read = Arc::new(naparnik_tools::fs::ReadFile);
        tools.register(read).unwrap();
        let protected = vec![options.settings_dir(tmp.path())];
        let policy = PermissionPolicy::new(options.mode, &options.rules, &root, protected)
            .unwrap()
            .with_confirmations(options.confirmations)
            .with_agents(options.consent);
        let engine = Engine::spawn(backend, tools, policy, config);
        let session = Self {
            engine,
            fake,
            agents,
            tmp,
        };
        session.op(Op::UserInput {
            text: PARENT.into(),
        });
        session
    }

    fn op(&self, op: Op) {
        self.engine.ops.send(op).unwrap();
    }

    async fn until(&mut self, pred: impl Fn(&Event) -> bool) -> Vec<Event> {
        self.until_within(WAIT, pred).await
    }

    /// [`until`](Self::until) with a wait of its own: a code agent's work is real Git, so its tests
    /// wait up to [`GIT_WAIT`].
    async fn until_within(&mut self, wait: Duration, pred: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            let next = tokio::time::timeout(wait, self.engine.events.recv()).await;
            let event = next
                .unwrap_or_else(|_| panic!("no event in time after {events:?}"))
                .expect("the engine stopped");
            let last = pred(&event);
            events.push(event);
            if last {
                return events;
            }
        }
    }

    async fn turn(&mut self) -> Vec<Event> {
        self.until(turn_ended).await
    }

    /// The next question, answered with `decision`.
    async fn asked(&mut self, decision: Decision) -> Asked {
        let mut events = self
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        let Some(Event::ApprovalRequested {
            request_id,
            kind,
            summary,
            risk,
            reason,
            preview,
            agent,
            always,
            ..
        }) = events.pop()
        else {
            unreachable!()
        };
        self.op(Op::Approval {
            request_id,
            decision,
        });
        Asked {
            kind,
            summary,
            risk,
            reason: reason.unwrap_or_default(),
            preview,
            agent,
            always,
        }
    }

    /// Every agent is gone, and so are its conversation and its stream.
    async fn cleaned_up(&self, conversations: &[&str]) {
        let settled = tokio::time::timeout(WAIT, self.agents.settled(|_| {})).await;
        assert!(settled.expect("the agents did not settle").is_none());
        assert_eq!(self.agents.0.available_permits(), MAX_AGENTS as usize);
        let mut deleted = self.fake.server().deleted.clone();
        deleted.sort();
        assert_eq!(deleted, conversations);
        assert_eq!(Arc::strong_count(&self.fake.open), 1);
    }
}

struct Asked {
    kind: ApprovalKind,
    summary: String,
    risk: Option<Risk>,
    reason: String,
    preview: Option<String>,
    agent: Option<AgentQuestion>,
    always: Option<String>,
}

fn no() -> Decision {
    Decision::Deny { comment: None }
}

/// Whether `event` ends a turn.
fn turn_ended(event: &Event) -> bool {
    matches!(
        event,
        Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
    )
}

fn questions(events: &[Event]) -> usize {
    let asked = |e: &&Event| matches!(e, Event::ApprovalRequested { .. });
    events.iter().filter(asked).count()
}

/// The progress lines of the call `id`.
fn progress_of(events: &[Event], id: &str) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::ToolOutputDelta { call_id, text } if call_id == id => {
                Some(text.trim_end().to_owned())
            }
            _ => None,
        })
        .collect()
}

/// One agent with these replies, started in full-auto.
fn one_agent(replies: Vec<Reply>) -> Fake {
    let start = Reply::Say(String::new(), vec![agent("c1", "task-1")]);
    Fake::new(vec![
        (PARENT, vec![start, say("Итог.")]),
        ("task-1", replies),
    ])
}

/// The result of the only agent as the model got it.
fn result(session: &Session) -> ToolContent {
    session.fake.results(PARENT, 0).remove(0)
}

fn text_of(result: &ToolContent) -> &str {
    result.content.as_deref().unwrap_or_default()
}

#[tokio::test]
async fn an_empty_successful_stream_does_not_repeat_the_call_or_its_result() {
    let replies = vec![read("r1", "src/a.rs"), say("Готово.")];
    let mut fake = Fake::new(vec![(PARENT, replies)]);
    fake.empty_reply = Some(2);
    let mut session = Session::start(fake, &Options::default());
    let events = session.turn().await;
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            executed_calls: 1,
            ..
        })
    ));
    assert_eq!(session.fake.sent(PARENT).len(), 2);
    assert_eq!(result(&session).status, ToolStatus::Ok);
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("read_file") && message.contains("r1"))));
    session.op(Op::UserInput {
        text: "дальше".into(),
    });
    session.turn().await;
    let sent = session.fake.sent(PARENT);
    assert_eq!(sent.len(), 3);
    assert!(matches!(&sent[2].content, OutgoingContent::Text(text)
        if text.contains("read_file") && text.contains("r1") && text.ends_with("дальше")));
}

#[tokio::test]
async fn an_agent_is_asked_about_and_answers_with_checked_references() {
    let reported = "Нашёл в src/a.rs:2, а не в src/a.rs:99.";
    let fake = one_agent(vec![read("r1", "src/a.rs"), say(reported)]);
    let options = Options {
        mode: PermissionMode::Ask,
        ..Options::default()
    };
    let mut session = Session::start(fake, &options);
    let asked = session.asked(Decision::Allow).await;
    assert_eq!(asked.kind, ApprovalKind::Tool);
    assert_eq!(asked.summary, "research: T-task-1");
    assert_eq!(asked.risk, Some(Risk::Execute));
    assert_eq!(asked.preview.as_deref(), Some("task-1"));
    let events = session.turn().await;
    assert_eq!(questions(&events), 0);
    assert_eq!(
        progress_of(&events, "c1"),
        [
            "запущен",
            "read_file src/a.rs",
            "готово, ссылок подтверждено: 1, не подтверждено: 1 (src/a.rs:99)"
        ]
    );
    let result = result(&session);
    assert_eq!(result.status, ToolStatus::Ok);
    let text = text_of(&result);
    assert!(
        text.contains("(research: T-task-1)\nStatus: done\n"),
        "{text}"
    );
    assert!(
        text.contains("found in the project: 1; NOT verified"),
        "{text}"
    );
    assert!(text.contains(": 1: src/a.rs:99\n"), "{text}");
    assert!(text.ends_with(reported), "{text}");

    // The agent knows its task and its role, and has no way to change anything.
    let first = &session.fake.sent("task-1")[0];
    let OutgoingContent::Text(sent) = &first.content else {
        panic!("{first:?}")
    };
    assert!(sent.contains(model_text::RESEARCH_INSTRUCTION), "{sent}");
    assert!(!sent.contains(PARENT), "{sent}");
    let tools: Vec<&str> = first.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tools, ["read_file", "list_dir", "glob", "grep"]);
    let read = session.fake.results("task-1", 0);
    assert!(text_of(&read[0]).contains("2\ttwo"), "{read:?}");
    session.cleaned_up(&["conv-2"]).await;
}

#[tokio::test]
async fn the_report_explains_how_many_references_were_checked() {
    let tmp = project();
    std::fs::write(tmp.path().join("proj/src/a.rs"), "line\n".repeat(201)).unwrap();
    let refs: Vec<_> = (1..=201).map(|n| format!("src/a.rs:{n}")).collect();
    let fake = one_agent(vec![say(&refs.join(" "))]);
    let mut session = Session::start_in(tmp, fake, &Options::default());
    session.turn().await;
    let result = result(&session);
    let text = text_of(&result);
    assert!(
        text.contains("found in the project: 200; NOT verified"),
        "{text}"
    );
    assert!(text.contains("first 200"), "{text}");
    assert!(text.contains(": 1: src/a.rs:201\n"), "{text}");
}

#[tokio::test]
async fn three_agents_run_at_once_and_the_fourth_waits() {
    let (mut session, gate) = three_running_agents().await;
    gate.add_permits(1);
    let events = session.turn().await;
    let end = events.last();
    assert!(matches!(end, Some(Event::TurnCompleted { .. })), "{end:?}");
    // Each answer went to its own call, whatever conversation it came from.
    for (n, result) in session.fake.results(PARENT, 0).iter().enumerate() {
        let n = n + 1;
        assert_eq!(result.tool_call_id, format!("c{n}"));
        assert!(
            text_of(result).ends_with(&format!("answer-{n}")),
            "{result:?}"
        );
    }
    session
        .cleaned_up(&["conv-2", "conv-3", "conv-4", "conv-5"])
        .await;
}

async fn three_running_agents() -> (Session, Arc<Semaphore>) {
    three_with(&Options::default()).await
}

async fn three_with(options: &Options) -> (Session, Arc<Semaphore>) {
    let gate = Arc::new(Semaphore::new(0));
    let held = |text: &str| vec![Reply::Held(Arc::clone(&gate), text.to_owned())];
    let calls = ["1", "2", "3", "4"].map(|n| agent(&format!("c{n}"), &format!("task-{n}")));
    let fake = Fake::new(vec![
        (
            PARENT,
            vec![Reply::Say(String::new(), calls.into()), say("Итог.")],
        ),
        ("task-1", held("answer-1")),
        ("task-2", held("answer-2")),
        ("task-3", held("answer-3")),
        ("task-4", held("answer-4")),
    ]);
    let mut session = Session::start(fake, options);
    session
        .until(|e| matches!(e, Event::ToolOutputDelta { text, .. } if text.starts_with("ждёт")))
        .await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while session.fake.server().sent.len() < 4 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        session.fake.server().created,
        4,
        "the parent and three agents"
    );
    (session, gate)
}

#[tokio::test]
async fn agents_use_the_current_mode() {
    let (mut session, gate) = three_running_agents().await;
    session.op(Op::SetMode {
        mode: PermissionMode::Plan,
    });
    gate.add_permits(1);
    let events = session.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert!(session.fake.sent("task-4").is_empty());
    assert_eq!(session.fake.server().created, 4);
    let results = session.fake.results(PARENT, 0);
    assert_eq!(results[3].tool_call_id, "c4");
    assert_eq!(
        text_of(&results[3]),
        naparnik_core::refusal::DenyReason::PlanReadOnly.model()
    );
    session.cleaned_up(&["conv-2", "conv-3", "conv-4"]).await;
}

#[tokio::test]
async fn server_and_writing_tools_are_refused_without_a_question() {
    for confirmations in [Confirmations::Normal, Confirmations::SkipAll] {
        let calls = vec![
            call("s1", "mcp__syntax-checker__validate", &json!({})),
            call("s2", "edit_file", &json!({"path": "src/a.rs"})),
            agent("s3", "nested"),
        ];
        let replies = vec![Reply::Say(String::new(), calls), say("Без них.")];
        let options = Options {
            confirmations,
            ..Options::default()
        };
        let mut session = Session::start(one_agent(replies), &options);
        let events = session.turn().await;
        assert_eq!(questions(&events), 0, "{events:?}");
        for refused in session.fake.results("task-1", 0) {
            assert_eq!(refused.status, ToolStatus::Rejected);
            assert_eq!(text_of(&refused), model_text::NO_SERVER_TOOLS);
        }
        session.cleaned_up(&["conv-2"]).await;
    }
}

/// The question of an agent names the agent; a new mode of the session reaches the agent before
/// the answer given after it.
#[tokio::test]
async fn a_question_of_an_agent_goes_to_the_user_and_a_new_mode_to_the_agent() {
    let replies = vec![
        read("r1", "../outside.txt"),
        read("r2", "../outside.txt"),
        read("r3", "../outside.txt"),
        say("Всё."),
    ];
    let mut session = Session::start(one_agent(replies), &Options::default());
    let comment = Decision::Deny {
        comment: Some("не туда".into()),
    };
    let asked = session.asked(comment).await;
    assert_eq!(asked.kind, ApprovalKind::Tool);
    assert_eq!(asked.risk, Some(Risk::ReadOnly));
    assert!(asked.summary.ends_with("outside.txt"), "{}", asked.summary);
    let title = "агент \"T-task-1\", read_file: ";
    assert!(asked.reason.starts_with(title), "{}", asked.reason);

    let events = session
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    let Some(Event::ApprovalRequested { request_id, .. }) = events.last() else {
        unreachable!()
    };
    session.op(Op::SetMode {
        mode: PermissionMode::Plan,
    });
    session.op(Op::Approval {
        request_id: *request_id,
        decision: Decision::Allow,
    });
    // Plan applies both to the pending read and to the next one.
    let events = session.turn().await;
    assert_eq!(questions(&events), 0, "{events:?}");
    let status = |n: usize| session.fake.results("task-1", n)[0].status;
    assert_eq!(text_of(&session.fake.results("task-1", 0)[0]), "не туда");
    assert_eq!([status(0), status(1), status(2)], [ToolStatus::Rejected; 3]);
    assert_eq!(
        text_of(&session.fake.results("task-1", 1)[0]),
        text_of(&session.fake.results("task-1", 2)[0])
    );
}

#[tokio::test]
async fn an_interrupt_stops_the_agent_and_deletes_its_conversation() {
    for op in [Op::Interrupt, Op::Shutdown] {
        let mut session = Session::start(one_agent(vec![Reply::Hang]), &Options::default());
        while session.fake.sent("task-1").is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        session.op(op);
        let events = session.turn().await;
        assert_eq!(events.last(), Some(&Event::TurnInterrupted));
        session.cleaned_up(&["conv-2"]).await;
    }
    // Also while the conversation is only being created.
    let mut fake = one_agent(vec![Reply::Hang]);
    fake.create_delay = Duration::from_millis(300);
    let mut session = Session::start(fake, &Options::default());
    while session.fake.server().created < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    session.op(Op::Interrupt);
    session.turn().await;
    session.cleaned_up(&["conv-2"]).await;
}

#[tokio::test]
async fn an_interrupt_during_slow_creation_warns_about_the_agent_conversation() {
    let mut fake = one_agent(vec![Reply::Hang]);
    fake.create_delay = Duration::from_secs(3);
    let mut session = Session::start(fake, &Options::default());
    tokio::time::timeout(WAIT, async {
        while session.fake.server().created < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    session.op(Op::Interrupt);
    let warned = |e: &Event| {
        matches!(e, Event::Warning { message }
            if message.contains("T-task-1") && message.contains("мог остаться"))
    };
    let events = session.until(warned).await;
    assert!(events.contains(&Event::TurnInterrupted), "{events:?}");
    session.cleaned_up(&[]).await;
}

const LIMITED_HEAD: &str = "Agent (research: T-task-1)\n\
    Status: failed: ошибка сервера (HTTP 429, rate_limit_exceeded): Too many requests\n\
    References path:line in the answer: none\n\
    The agent's own words follow; they are not checked:\n";

#[tokio::test]
async fn a_rate_limited_agent_gives_the_model_the_server_words_only() {
    let mut session = Session::start(one_agent(vec![Reply::RateLimited]), &Options::default());
    let events = session.turn().await;
    // The sub-agent's failure comes back as its tool result, not as an engine error event, and no
    // event carries the advice either.
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    assert!(
        !format!("{events:?}").contains("запросы реже"),
        "{events:?}"
    );
    let failed = result(&session);
    assert_eq!(failed.status, ToolStatus::Error);
    let text = text_of(&failed);
    assert!(text.contains("Too many requests"), "{text}");
    assert!(!text.contains("запросы реже"), "{text}");
    assert!(!text.contains("5 минут"), "{text}");
    assert_eq!(text, format!("{LIMITED_HEAD}(the agent gave no answer)"));
}

#[tokio::test]
async fn a_rate_limit_leaves_the_same_room_for_the_last_agent_message() {
    // report reserves 80 characters. At one over the boundary truncate_middle
    // reserves another 64 and keeps 100 characters at each end.
    let options = Options {
        max_output: LIMITED_HEAD.chars().count() + 80 + 264,
        ..Options::default()
    };
    for length in [264, 265] {
        let answer = "я".repeat(length);
        let first = Reply::Say(
            answer.clone(),
            vec![call("r1", "read_file", &json!({"path": "src/a.rs"}))],
        );
        let mut session = Session::start(one_agent(vec![first, Reply::RateLimited]), &options);
        session.turn().await;
        let failed = result(&session);
        assert_eq!(failed.status, ToolStatus::Error);
        let expected = if length == 264 {
            answer
        } else {
            let end = "я".repeat(100);
            format!("{end}\n[… 65 characters omitted …]\n{end}")
        };
        assert_eq!(text_of(&failed), format!("{LIMITED_HEAD}{expected}"));
    }
}

#[tokio::test]
async fn the_status_comes_from_the_engine() {
    // The agent's own words claim success.
    let claim = |id: &str| {
        let call = call(id, "read_file", &json!({"path": "src/a.rs"}));
        Reply::Say("Готово, всё сделано.".into(), vec![call])
    };
    let mut failing = Session::start(
        one_agent(vec![claim("r1"), Reply::Fail]),
        &Options::default(),
    );
    let events = failing.turn().await;
    assert_eq!(questions(&events), 0);
    let failed = result(&failing);
    assert_eq!(failed.status, ToolStatus::Error);
    assert!(text_of(&failed).contains("Status: failed: "), "{failed:?}");
    failing.cleaned_up(&["conv-2"]).await;

    let options = Options {
        max_rounds: Some(1),
        ..Options::default()
    };
    let mut rounds = Session::start(one_agent(vec![claim("r1"), claim("r2")]), &options);
    let asked = rounds.asked(no()).await;
    assert_eq!(asked.kind, ApprovalKind::ContinueTurn);
    assert!(
        asked.reason.starts_with("агент \"T-task-1\": "),
        "{}",
        asked.reason
    );
    rounds.turn().await;
    let limited = result(&rounds);
    assert_eq!(limited.status, ToolStatus::Error);
    assert!(text_of(&limited).contains("Status: limit: "), "{limited:?}");
    rounds.cleaned_up(&["conv-2"]).await;

    let mut fake = one_agent(vec![]);
    fake.used_percent = 99.9;
    let mut budget = Session::start(fake, &Options::default());
    let asked = budget.asked(no()).await;
    assert_eq!(asked.kind, ApprovalKind::ContinueTurn);
    budget.turn().await;
    assert!(text_of(&result(&budget)).contains("Status: limit: "));
    assert_eq!(
        budget.fake.server().created,
        1,
        "no conversation was started"
    );
    budget.cleaned_up(&[]).await;
}

#[tokio::test]
async fn nothing_starts_in_plan_mode_after_a_refusal_or_without_a_call() {
    let plan = Options {
        mode: PermissionMode::Plan,
        ..Options::default()
    };
    let mut session = Session::start(one_agent(vec![]), &plan);
    assert_eq!(questions(&session.turn().await), 0);
    assert_eq!(result(&session).status, ToolStatus::Rejected);
    assert_eq!(session.fake.server().created, 1);

    let ask = Options {
        mode: PermissionMode::Ask,
        ..Options::default()
    };
    let mut session = Session::start(one_agent(vec![]), &ask);
    session.asked(no()).await;
    session.turn().await;
    assert_eq!(result(&session).status, ToolStatus::Rejected);
    assert_eq!(session.fake.server().created, 1);

    // The user asked only for a plan: the model answers with text, and nothing else happens.
    let only_plan = Fake::new(vec![(PARENT, vec![say("План: 1. Найти. 2. Исправить.")])]);
    let mut session = Session::start(only_plan, &Options::default());
    session.turn().await;
    assert_eq!(session.fake.server().created, 1);
    session.cleaned_up(&[]).await;
}

#[tokio::test]
async fn bad_arguments_start_nothing() {
    let calls = vec![
        call(
            "c1",
            "run_agent",
            &json!({"title": "T", "role": "research"}),
        ),
        call(
            "c2",
            "run_agent",
            &json!({"title": "T", "task": "t", "role": "writer"}),
        ),
        call(
            "c3",
            "run_agent",
            &json!({"title": " \n", "task": "t", "role": "research"}),
        ),
    ];
    let replies = vec![Reply::Say(String::new(), calls), say("Итог.")];
    let mut session = Session::start(Fake::new(vec![(PARENT, replies)]), &asking());
    assert_eq!(questions(&session.turn().await), 0);
    for result in session.fake.results(PARENT, 0) {
        assert_eq!(result.status, ToolStatus::Error);
        assert_eq!(text_of(&result), model_text::BAD_ARGUMENTS);
    }
    assert_eq!(session.fake.server().created, 1);
}

/// A long answer is cut, the status and the checks are not; a conversation that could not be
/// deleted is a warning, not a failure of the agent.
#[tokio::test]
async fn the_result_fits_the_output_limit_and_a_failed_deletion_is_a_warning() {
    let mut fake = one_agent(vec![say(&format!("src/a.rs:1 {}", "слово ".repeat(2000)))]);
    fake.delete_fails = true;
    let options = Options {
        max_output: 1500,
        ..Options::default()
    };
    let mut session = Session::start(fake, &options);
    let events = session.turn().await;
    let result = result(&session);
    let text = text_of(&result);
    assert_eq!(result.status, ToolStatus::Ok);
    assert!(text.chars().count() <= 1500, "{}", text.chars().count());
    assert!(text.contains("Status: done\n"), "{text}");
    assert!(text.contains("found in the project: 1\n"), "{text}");
    assert!(text.contains("characters omitted"), "{text}");
    let warned = |e: &Event| matches!(e, Event::Warning { message } if message.contains("не удалён на сервере"));
    assert!(events.iter().any(warned), "{events:?}");
}
