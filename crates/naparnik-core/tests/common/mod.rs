//! Shared helpers of the engine tests: a harness around [`Engine`] with a [`ScriptedBackend`],
//! fake tools that record their start and end, and an in-memory project for the fixture replays.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use naparnik_api::{Budget, BudgetLimit, BudgetLimits, OutgoingMessage, ToolContent, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::engine::{Engine, EngineConfig, EngineHandle};
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::protocol::{AgentQuestion, Event, Op, Risk};
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::ScriptedBackend;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub const ROOT: &str = "/proj";
const WAIT: Duration = Duration::from_secs(10);

pub fn config() -> EngineConfig {
    let mut config = EngineConfig::new(PathBuf::from(ROOT), PathBuf::from(ROOT));
    config.session_id = "s1".to_owned();
    config
}

pub fn policy(mode: PermissionMode) -> PermissionPolicy {
    policy_with(mode, PermissionRules::default())
}

#[expect(clippy::needless_pass_by_value)] // gates: existing offender
pub fn policy_with(mode: PermissionMode, rules: PermissionRules) -> PermissionPolicy {
    PermissionPolicy::new(mode, &rules, Path::new(ROOT), Vec::new()).unwrap()
}

pub fn budget() -> Budget {
    Budget {
        limits: BudgetLimits {
            sliding_5h: Some(BudgetLimit {
                used_percent: 12.5,
                resets_at: None,
            }),
            weekly: Some(BudgetLimit {
                used_percent: 3.0,
                resets_at: None,
            }),
        },
    }
}

/// A running engine and the script behind it.
pub struct Harness {
    pub script: ScriptedBackend,
    pub engine: EngineHandle,
    pub tools: ToolRegistry,
}

impl Harness {
    /// Starts the engine and skips [`Event::SessionStarted`].
    #[allow(clippy::panic)] // test helper: panicking fails the test
    pub async fn start(
        script: ScriptedBackend,
        tools: ToolRegistry,
        policy: PermissionPolicy,
        config: EngineConfig,
    ) -> Self {
        let engine = Engine::spawn(script.shared(), tools.clone(), policy, config);
        let mut h = Self {
            script,
            engine,
            tools,
        };
        match h.next().await {
            Event::SessionStarted {
                session_id,
                conversation_uuid: None,
                cwd,
            } => {
                assert_eq!(session_id, "s1");
                assert_eq!(cwd, PathBuf::from(ROOT));
            }
            other => panic!("expected session_started, got {other:?}"),
        }
        h
    }

    pub fn send(&self, op: Op) {
        self.engine.ops.send(op).unwrap();
    }

    pub fn input(&self, text: &str) {
        self.send(Op::UserInput {
            text: text.to_owned(),
        });
    }

    #[allow(clippy::panic)] // test helper: panicking fails the test
    pub async fn next(&mut self) -> Event {
        match tokio::time::timeout(WAIT, self.engine.events.recv()).await {
            Ok(Some(event)) => event,
            Ok(None) => panic!("the engine stopped"),
            Err(_) => panic!("no event in {WAIT:?}"),
        }
    }

    /// Events up to and including the first one that matches.
    pub async fn until(&mut self, pred: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut out = Vec::new();
        loop {
            let event = self.next().await;
            let done = pred(&event);
            out.push(event);
            if done {
                return out;
            }
        }
    }

    /// Events up to the end of the turn (completed, interrupted or error).
    pub async fn turn(&mut self) -> Vec<Event> {
        self.until(|e| {
            matches!(
                e,
                Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
            )
        })
        .await
    }

    /// The request id of the approval request in `events`.
    pub fn request_id(events: &[Event]) -> u64 {
        events
            .iter()
            .find_map(|e| match e {
                Event::ApprovalRequested { request_id, .. } => Some(*request_id),
                _ => None,
            })
            .expect("no approval request")
    }

    /// The messages sent so far (the conversation is always `conv-1`).
    pub fn sent(&self) -> Vec<OutgoingMessage> {
        self.script
            .sent()
            .into_iter()
            .map(|(conversation, message)| {
                assert_eq!(conversation, "conv-1");
                message
            })
            .collect()
    }

    pub fn user(&self, parent: Option<&str>, text: &str) -> OutgoingMessage {
        OutgoingMessage::user(parent.map(str::to_owned), text, self.tools.client_tools())
    }

    /// Stops the engine and checks the script.
    pub async fn finish(mut self) {
        self.send(Op::Shutdown);
        tokio::time::timeout(WAIT, &mut self.engine.task)
            .await
            .expect("the engine did not stop")
            .unwrap();
        assert_eq!(self.script.open_streams(), 0, "a stream was left open");
        self.script.verify();
    }
}

/// One element of a `role: tool` message.
pub fn result(call_id: &str, status: ToolStatus, content: Option<&str>) -> ToolContent {
    ToolContent {
        tool_call_id: call_id.to_owned(),
        status,
        content: content.map(str::to_owned),
    }
}

pub fn tool_msg(parent: &str, results: Vec<ToolContent>) -> OutgoingMessage {
    OutgoingMessage::tool_results(parent, results)
}

/// What fake tools did, in order: `start <name> <summary>`, `end <name> <summary>`.
#[derive(Debug, Clone, Default)]
pub struct Log {
    lines: Arc<Mutex<Vec<String>>>,
    tokens: Arc<Mutex<Vec<CancellationToken>>>,
}

impl Log {
    pub fn push(&self, line: String) {
        self.lines.lock().unwrap().push(line);
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    pub fn tokens(&self) -> Vec<CancellationToken> {
        self.tokens.lock().unwrap().clone()
    }

    /// Waits until a line equal to `line` is logged.
    pub async fn wait_for(&self, line: &str) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while !self.lines().iter().any(|l| l == line) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{line:?} never logged: {:?}",
                self.lines()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// A tool that logs its start and end, sleeps `delay` (or waits for cancellation when
/// `hang`), and answers `output`. Its summary is the `path` or `command` argument.
pub struct FakeTool {
    pub name: &'static str,
    pub risk: Risk,
    pub output: String,
    pub delay: Duration,
    pub hang: bool,
    pub log: Log,
    /// What [`Tool::preview`] returns.
    pub preview: Option<String>,
    /// [`Tool::preview`] blocks until this gets a message or its sender is dropped (at most
    /// 10 s): a slow preview.
    pub preview_gate: Option<Arc<Mutex<std::sync::mpsc::Receiver<()>>>>,
}

impl FakeTool {
    pub fn new(name: &'static str, risk: Risk, log: &Log) -> Self {
        Self {
            name,
            risk,
            output: format!("{name} done"),
            delay: Duration::ZERO,
            hang: false,
            log: log.clone(),
            preview: None,
            preview_gate: None,
        }
    }

    pub fn with_preview(mut self, preview: &str) -> Self {
        self.preview = Some(preview.to_owned());
        self
    }

    pub fn hanging(mut self) -> Self {
        self.hang = true;
        self
    }
}

fn arg_summary(args: &Value) -> String {
    args.get("path")
        .or_else(|| args.get("command"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

#[async_trait]
impl Tool for FakeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.to_owned(),
            description: format!("fake {}", self.name),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        self.risk
    }

    fn summary(&self, args: &Value, _: &ToolContext) -> String {
        arg_summary(args)
    }

    fn agent_question(&self, _: &Value, _: &ToolContext) -> Option<AgentQuestion> {
        (self.name == "run_agent").then_some(AgentQuestion::Start { sandboxed: false })
    }

    /// `unsandboxed: true` with a `reason`, like `run_command`.
    fn escalation(&self, args: &Value) -> Option<String> {
        (args.get("unsandboxed") == Some(&Value::Bool(true)))
            .then(|| {
                args.get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .flatten()
    }

    /// The argument `must_ask`.
    fn must_ask(&self, args: &Value, _: &ToolContext) -> Option<String> {
        args.get("must_ask")?.as_str().map(str::to_owned)
    }

    fn preview(&self, _: &Value, _: &ToolContext) -> Option<String> {
        if let Some(gate) = &self.preview_gate {
            let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(10));
        }
        self.preview.clone()
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let summary = arg_summary(&args);
        let unsandboxed = if ctx.unsandboxed { " unsandboxed" } else { "" };
        self.log
            .push(format!("start {} {summary}{unsandboxed}", self.name));
        if self.hang {
            self.log.tokens.lock().unwrap().push(ctx.cancel.clone());
            ctx.cancel.cancelled().await;
            self.log.push(format!("cancelled {} {summary}", self.name));
            return ToolOutput::error("cancelled");
        }
        let delay = args
            .get("delay_ms")
            .and_then(Value::as_u64)
            .map_or(self.delay, Duration::from_millis);
        tokio::time::sleep(delay).await;
        self.log.push(format!("end {} {summary}", self.name));
        ToolOutput::ok(format!("{} {summary}", self.output))
    }
}

pub fn registry(tools: Vec<FakeTool>) -> ToolRegistry {
    let mut r = ToolRegistry::new();
    for t in tools {
        r.register(Arc::new(t)).unwrap();
    }
    r
}

/// An in-memory project: path (with `/`) -> text.
pub type Files = Arc<Mutex<BTreeMap<String, String>>>;

/// `list_dir`, `read_file`, `edit_file`, `run_command` over [`Files`], shaped like the
/// answers stored in the `typo_fix` fixture.
pub struct MemTool {
    name: &'static str,
    files: Files,
}

pub fn mem_tools(files: &Files) -> ToolRegistry {
    let mut r = ToolRegistry::new();
    for name in ["list_dir", "read_file", "edit_file", "run_command"] {
        r.register(Arc::new(MemTool {
            name,
            files: Arc::clone(files),
        }))
        .unwrap();
    }
    r
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[async_trait]
impl Tool for MemTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.to_owned(),
            description: format!("in-memory {}", self.name),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        match self.name {
            "edit_file" => Risk::Edit,
            "run_command" => Risk::Execute,
            _ => Risk::ReadOnly,
        }
    }

    fn summary(&self, args: &Value, _: &ToolContext) -> String {
        arg_summary(args)
    }

    async fn run(&self, args: Value, _: &ToolContext) -> ToolOutput {
        let mut files = self.files.lock().unwrap();
        match self.name {
            "list_dir" => {
                let dir = str_arg(&args, "path").trim_start_matches("./");
                let prefix = if dir == "." || dir.is_empty() {
                    String::new()
                } else {
                    format!("{}/", dir.trim_end_matches('/'))
                };
                let mut names: Vec<String> = files
                    .keys()
                    .filter_map(|p| p.strip_prefix(&prefix))
                    .map(|rest| match rest.split_once('/') {
                        Some((d, _)) => format!("{d}/"),
                        None => rest.to_owned(),
                    })
                    .collect();
                names.dedup();
                ToolOutput::ok(names.join("\n"))
            }
            "read_file" => match files.get(str_arg(&args, "path")) {
                Some(text) => ToolOutput::ok(text.clone()),
                None => ToolOutput::error("no such file"),
            },
            "edit_file" => {
                let path = str_arg(&args, "path");
                let (old, new) = (str_arg(&args, "old_string"), str_arg(&args, "new_string"));
                match files.get_mut(path) {
                    Some(text) if text.contains(old) => {
                        *text = text.replacen(old, new, 1);
                        ToolOutput::ok(format!("edited {path}"))
                    }
                    _ => ToolOutput::error("old_string not found"),
                }
            }
            _ => {
                // "cargo run": prints the string literal of `println!` in src/main.rs.
                let main = files.get("src/main.rs").cloned().unwrap_or_default();
                let printed = main
                    .split_once("println!(\"")
                    .and_then(|(_, rest)| rest.split_once("\")"))
                    .map(|(s, _)| s.to_owned())
                    .unwrap_or_default();
                ToolOutput::ok(format!("exit code 0\nstdout:\n{printed}\n"))
            }
        }
    }
}
