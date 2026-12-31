//! The protocol between the engine and any front end: a queue of [`Op`]s in, a queue of
//! [`Event`]s out (`docs/ARCHITECTURE.md` §3.2).
//!
//! The JSON form (`{"type": "...", ...}`) is a public format: `exec --json` prints events as is and
//! session logs store them. Changing a name here changes that format.

use std::path::PathBuf;

use naparnik_api::{ApiError, ErrorKind, RateLimit};
use serde::{Deserialize, Serialize};

use crate::config::{AgentConsent, PermissionMode};
use crate::text;
use crate::user_question::UserQuestion;

/// The complete journal representation of a confirmed attachment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentMeta {
    pub uuid: String,
    pub filename: String,
    pub size_bytes: u64,
    pub kind: naparnik_api::AttachmentKind,
}

/// A command from the front end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Op {
    /// The reading displayed by `/budget`. Updates the gate and emits a status. Not journaled.
    #[serde(skip)]
    BudgetRead(naparnik_api::Budget),
    /// Before a [`Op::UserInput`] or [`Op::Btw`] with pasted text in it: the words of that message the
    /// user typed. Only they name resources (`@server:address`). Not journaled.
    Typed { words: String },
    /// The user's message; starts a turn.
    UserInput { text: String },
    /// Wake the engine for a checked draft. No data or path in the op.
    #[serde(skip)]
    SubmitAttachments,
    /// `!command`: run by the user, without a question. A turn with one call; the command and
    /// its result go to the model with the next message.
    UserCommand { command: String },
    /// The answer to an [`Event::ApprovalRequested`] or an [`Event::Question`].
    Approval { request_id: u64, decision: Decision },
    /// Stop the current turn (stream, running tools).
    Interrupt,
    /// Ask the server to compact the conversation. Answered by `Compacted`, `Error`, or a
    /// `Warning` when an `Interrupt` gives it up.
    Compact { instruction: String },
    /// Change the permission mode for the next calls.
    SetMode { mode: PermissionMode },
    /// Every agent running now is asked to finish and to return what it has.
    FinishAgents,
    /// `/agents ask`: the agents of the project ask again, those running now too. Only the user's
    /// front end sends it, and no op does the opposite: that takes an answer to a question.
    AgentsAsk,
    /// `/add-dir`: the directory counts like the project until the session ends. Only the user's
    /// front end sends it.
    AddDir { path: PathBuf },
    /// A message for a turn without tools: every call of it is refused, so the model can only
    /// answer with what it already knows. The last turn of an agent asked to finish.
    Conclude { text: String },
    /// `/btw`: a question answered without tools on a branch of its own, so the conversation does
    /// not know it. A turn for the front end; neither the question nor the answer is journaled.
    Btw { text: String },
    /// Forget the conversation: the next input starts a new one.
    NewConversation,
    /// `/rewind`: go back to before an earlier message ([`crate::rewind`]). Only between turns.
    /// Answered by a `Warning` for each file that was not put back and one `Notice`.
    Rewind(Box<crate::rewind::Request>),
    /// `/rename`: the user names the session and the server conversation; `RenameChat` cannot
    /// change the name after it. Answered by a `Notice`, after a `Warning` if the server did
    /// not take the name.
    Rename { title: String },
    /// Stop the engine.
    Shutdown,
}

/// The user's answer to an approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Decision {
    /// `allow_agent`: "everything of this agent" in the journals of older versions.
    #[serde(alias = "allow_agent")]
    Allow,
    /// Allow and save it: an `allow` rule for this kind of call, or, in a question with
    /// [`AgentQuestion::consent`], that the agents of the project work without questions.
    AllowAlways,
    /// The agent that asks finishes now and returns what it has. An answer only where the
    /// question offers it; elsewhere a plain "no".
    FinishAgent,
    /// Refuse; the comment goes to the model.
    Deny { comment: Option<String> },
    /// The plan of an [`Event::Question`] is approved: the session goes on in `mode` (`ask` or
    /// `auto-edit`; any other is a refusal). To any other question it is a plain "no".
    ApprovePlan { mode: PermissionMode },
    /// The answer to a choice of an [`Event::Question`]. To any other question it is a plain "no".
    Answer { text: String },
}

impl Decision {
    /// What was asked about goes on.
    pub fn allows(&self) -> bool {
        matches!(self, Self::Allow | Self::AllowAlways)
    }

    /// The comment of a refusal.
    pub fn into_comment(self) -> Option<String> {
        match self {
            Self::Deny { comment } => comment,
            _ => None,
        }
    }
}

/// A question about an agent (`run_agent`): what "always" means there, and which answer it has
/// besides the usual ones. "Always" covers the start of agents, their commands, the edits in
/// their own copies of the project and reading files outside it; dangerous commands, runs without
/// the sandbox, writes outside and `ask` rules are asked about all the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentQuestion {
    /// May the agent start? `sandboxed`: its commands run in the command sandbox.
    Start { sandboxed: bool },
    /// A call of a running agent that the consent covers.
    Call { sandboxed: bool },
    /// Any other question of a running agent.
    Other,
}

impl AgentQuestion {
    /// How [`Decision::FinishAgent`] reads in the front ends.
    pub const FINISH_LABEL: &str = text::AGENT_FINISH;

    /// What [`Decision::AllowAlways`] agrees to here; `None`: the usual rule for the call, if
    /// there is one.
    pub fn consent(self) -> Option<AgentConsent> {
        match self {
            Self::Start { sandboxed } | Self::Call { sandboxed } => {
                Some(AgentConsent::of(sandboxed))
            }
            Self::Other => None,
        }
    }

    /// How [`Decision::AllowAlways`] with a [`Self::consent`] reads in the front ends.
    pub fn always_label(self) -> Option<&'static str> {
        self.consent().map(|consent| match consent {
            AgentConsent::InSandbox => text::AGENTS_ALWAYS,
            AgentConsent::WithoutSandbox => text::AGENTS_ALWAYS_UNSANDBOXED,
        })
    }

    /// [`Decision::FinishAgent`] is offered: the agent is running.
    pub fn can_finish(self) -> bool {
        !matches!(self, Self::Start { .. })
    }
}

/// What a client tool call may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    ReadOnly,
    Edit,
    Execute,
    Network,
}

/// Who executes a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    /// One of our tools, run on the user's computer.
    Client,
    /// One of Naparnik's tools, run on the server after `accepted`.
    Server,
}

/// What an approval request is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    /// A client tool call.
    Tool,
    /// A client tool call that asks to run without the command sandbox
    /// ([`crate::tool::Tool::escalation`]; `reason` carries the model's reason). Asked in every
    /// mode; there is no "allow always" for it.
    Unsandboxed,
    /// A server tool call.
    ServerTool,
    /// The round limit of a turn is reached: continue?
    ContinueTurn,
    /// A server tool of the auto-accept list after `max_auto_accept_in_row` of them in a row:
    /// `Allow` accepts it and starts the count again, `Deny` stops the turn (the call and the
    /// rest of its message are rejected).
    ServerToolLimit,
    /// A resumed session had directories added to the project: open them again? A refusal only
    /// leaves them closed, the turn goes on.
    RestoreDirs,
}

/// A tool call of an assistant message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallInfo {
    pub id: String,
    pub name: String,
    /// JSON text as the model wrote it.
    pub arguments: String,
}

/// State of a plan step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

/// One step of the plan shown by the front end (`update_plan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    pub step: String,
    pub status: PlanStatus,
}

/// Result of a finished tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStatus {
    Ok,
    Error,
    Timeout,
    /// Refused by policy or by the user.
    Rejected,
    /// A server tool the client accepted.
    Accepted,
}

/// What the engine reports.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    SessionStarted {
        session_id: String,
        conversation_uuid: Option<String>,
        cwd: PathBuf,
    },
    /// The engine created the server conversation (lazily, on the first input).
    ConversationStarted {
        conversation_uuid: String,
    },
    /// The user's own text (never the environment preamble). Emitted after
    /// [`Event::TurnStarted`] once the budget gate let the turn go on; a turn stopped by the gate
    /// has none. A question with files waits for delivery confirmation.
    UserMessage {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentMeta>,
    },
    /// Transient. Bytes read by the HTTP client, then processing on the service.
    AttachmentProgress {
        filename: String,
        index: usize,
        total: usize,
        sent: u64,
        size_bytes: u64,
        processing: bool,
    },
    TurnStarted,
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    AssistantMessage {
        uuid: String,
        text: String,
        tool_calls: Vec<ToolCallInfo>,
        /// Taken from the saved conversation after a cut, and nothing tells whether it is whole. Not
        /// written when false (and absent from older journals).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        perhaps_cut: bool,
    },
    ToolCallStarted {
        call_id: String,
        name: String,
        /// Short human-readable description (path, command line).
        summary: String,
        kind: ToolKind,
    },
    /// A piece of the output of a running client call (`run_command`), in order, for live display
    /// only: the result still comes whole in `ToolCallFinished`. Front ends may ignore it; the
    /// session journal does not store it (like `TextDelta`).
    ToolOutputDelta {
        call_id: String,
        text: String,
    },
    ApprovalRequested {
        request_id: u64,
        call_id: Option<String>,
        kind: ApprovalKind,
        summary: String,
        risk: Option<Risk>,
        /// Why it is asked (e.g. "вне каталога проекта").
        reason: Option<String>,
        /// What the call would change, for a client call whose tool can tell
        /// ([`crate::tool::Tool::preview`]: the unified diff of an edit); shown with the question.
        #[serde(default)]
        preview: Option<String>,
        /// The question is about an agent, and has more answers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<AgentQuestion>,
        /// [`crate::permissions::PolicyDecision::Ask`]; only inside the process (the front ends and
        /// the journal have the reason).
        #[serde(skip)]
        reads_outside: Vec<PathBuf>,
        /// [`Decision::AllowAlways`] saves a client tool's rule
        /// ([`crate::permissions::PermissionPolicy::always_rule`]) or remembers a server tool's
        /// name until the session ends or, if an agent asked, until that agent ends.
        /// With `None` only [`AgentQuestion::consent`] can offer "always".
        /// Only inside the process.
        #[serde(skip)]
        always: Option<String>,
    },
    /// The model asks the user with a tool of its own; answered with [`Op::Approval`] too.
    Question {
        request_id: u64,
        call_id: Option<String>,
        question: UserQuestion,
    },
    ToolCallFinished {
        call_id: String,
        status: CallStatus,
        /// The beginning of the result for display (a diff for edits).
        output_preview: String,
        /// The call named a file or directory that does not exist
        /// ([`crate::tool::ToolOutput::missing`]): `status` stays `error`, front ends draw it
        /// calmly. Not written when false (and absent from older journals).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        missing: bool,
    },
    ServerToolProgress {
        name: String,
    },
    /// The result of a server tool arrived (after its `ToolCallFinished` with `accepted`).
    /// `summary`: one line for display ([`crate::server_tools::result_summary`]); the result
    /// itself stays on the server.
    ServerToolResult {
        call_id: String,
        name: String,
        status: CallStatus,
        summary: String,
    },
    PlanUpdated {
        explanation: Option<String>,
        items: Vec<PlanItem>,
    },
    Usage {
        prompt_tokens: u64,
        /// The part of `prompt_tokens` the server took from its cache (0 in events written
        /// before it was kept).
        #[serde(default)]
        cached_tokens: u64,
        completion_tokens: u64,
        context_tokens: u64,
        max_context: u64,
    },
    /// The limits of the key, percent used (0: not reported). `*_growth`: how much the limit
    /// grew since the previous reading ([`crate::limit_growth`]); absent without an earlier
    /// reading and when the limit did not go up.
    Budget {
        sliding_5h_percent: f64,
        weekly_percent: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sliding_5h_growth: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weekly_growth: Option<f64>,
    },
    /// Data for the status line, after each completed turn (before `TurnCompleted`). `None`:
    /// not known yet (no usage in this conversation since the last compaction, budget not
    /// fetched).
    Status {
        context_percent: Option<f64>,
        sliding_5h_percent: Option<f64>,
        weekly_percent: Option<f64>,
        mode: PermissionMode,
    },
    /// The conversation was compacted on the server.
    Compacted {
        status: String,
    },
    /// Something the user should know that did not stop the turn.
    Warning {
        message: String,
    },
    /// Information for the user that is not a problem (e.g. an "allow always" rule was saved).
    /// The text may hold model-derived parts: front ends sanitize it like any other.
    Notice {
        message: String,
    },
    /// The turn ended normally. `denied_calls`: calls refused by the policy or the user in this
    /// turn; `executed_calls`: client calls run plus server calls accepted; `stopped_by_user`: the
    /// user did not let the turn go on at the limit of rounds or of server calls (not written when
    /// false).
    TurnCompleted {
        last_message_uuid: Option<String>,
        denied_calls: u32,
        executed_calls: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stopped_by_user: bool,
    },
    TurnInterrupted,
    Error {
        kind: ErrorKind,
        message: String,
        /// Only for live display. JSON and journals retain the original message alone.
        #[serde(skip)]
        rate_limit: Option<RateLimit>,
    },
    /// Right after `SessionStarted`: the conversation of a resumed session cannot be continued
    /// (`kind: not_found` - deleted on the server; `access_denied` - not this key's). Also before
    /// the `Error` that ends a turn whose conversation was deleted while tools ran. The engine
    /// starts a new conversation on the next input; the journal is kept.
    ResumeFailed {
        conversation_uuid: String,
        kind: ErrorKind,
        message: String,
    },
}

impl Event {
    pub(crate) fn api_error(error: &ApiError) -> Self {
        Self::Error {
            kind: error.kind(),
            message: error.to_string(),
            rate_limit: error.rate_limit(),
        }
    }

    pub fn user(text: String) -> Self {
        Self::UserMessage {
            text,
            attachments: Vec::new(),
        }
    }

    /// The last event of an [`Op::Compact`] that did not fail: other warnings may come while it
    /// waits, and a compaction that was not enough is followed by the warning that says so.
    pub fn ends_compact(&self) -> bool {
        match self {
            Self::Compacted { status } => status != "compact_limited",
            Self::Warning { message } => [
                text::NOTHING_TO_COMPACT,
                text::COMPACT_INTERRUPTED,
                text::COMPACT_LIMITED,
            ]
            .contains(&message.as_str()),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[expect(clippy::needless_pass_by_value)] // gates: existing offender
    fn same<T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug>(
        value: T,
        json: &str,
    ) {
        assert_eq!(serde_json::to_string(&value).unwrap(), json);
        assert_eq!(serde_json::from_str::<T>(json).unwrap(), value);
    }

    #[test]
    fn ops_json() {
        same(
            Op::UserInput {
                text: "Привет".into(),
            },
            r#"{"type":"user_input","text":"Привет"}"#,
        );
        same(
            Op::Approval {
                request_id: 7,
                decision: Decision::Allow,
            },
            r#"{"type":"approval","request_id":7,"decision":{"type":"allow"}}"#,
        );
        same(
            Op::Approval {
                request_id: 8,
                decision: Decision::AllowAlways,
            },
            r#"{"type":"approval","request_id":8,"decision":{"type":"allow_always"}}"#,
        );
        same(
            Op::Approval {
                request_id: 9,
                decision: Decision::Deny {
                    comment: Some("нет".into()),
                },
            },
            r#"{"type":"approval","request_id":9,"decision":{"type":"deny","comment":"нет"}}"#,
        );
        same(Op::Interrupt, r#"{"type":"interrupt"}"#);
        same(
            Op::Compact {
                instruction: String::new(),
            },
            r#"{"type":"compact","instruction":""}"#,
        );
        same(
            Op::SetMode {
                mode: PermissionMode::AutoEdit,
            },
            r#"{"type":"set_mode","mode":"auto-edit"}"#,
        );
        same(Op::NewConversation, r#"{"type":"new_conversation"}"#);
        same(Op::Shutdown, r#"{"type":"shutdown"}"#);
        same(Op::FinishAgents, r#"{"type":"finish_agents"}"#);
        same(
            Op::AddDir {
                path: "/lib".into(),
            },
            r#"{"type":"add_dir","path":"/lib"}"#,
        );
        same(Op::AgentsAsk, r#"{"type":"agents_ask"}"#);
        same(Op::Btw { text: "x".into() }, r#"{"type":"btw","text":"x"}"#);
        let words = "x".into();
        same(Op::Typed { words }, r#"{"type":"typed","words":"x"}"#);
        let old: Decision = serde_json::from_str(r#"{"type":"allow_agent"}"#).unwrap();
        assert_eq!(old, Decision::Allow);
        same(Decision::FinishAgent, r#"{"type":"finish_agent"}"#);
        let approved = Decision::ApprovePlan {
            mode: PermissionMode::AutoEdit,
        };
        let answer = Decision::Answer { text: "x".into() };
        // The answers to the model's own questions permit nothing.
        assert!(!approved.allows() && !answer.allows());
        same(approved, r#"{"type":"approve_plan","mode":"auto-edit"}"#);
        same(answer, r#"{"type":"answer","text":"x"}"#);
    }

    #[test]
    #[expect(clippy::too_many_lines)] // gates: existing offender
    fn events_json() {
        same(
            Event::SessionStarted {
                session_id: "s1".into(),
                conversation_uuid: None,
                cwd: PathBuf::from("/p"),
            },
            r#"{"type":"session_started","session_id":"s1","conversation_uuid":null,"cwd":"/p"}"#,
        );
        same(
            Event::user("q".into()),
            r#"{"type":"user_message","text":"q"}"#,
        );
        same(Event::TurnStarted, r#"{"type":"turn_started"}"#);
        same(
            Event::TextDelta { text: "a".into() },
            r#"{"type":"text_delta","text":"a"}"#,
        );
        same(
            Event::ReasoningDelta { text: "r".into() },
            r#"{"type":"reasoning_delta","text":"r"}"#,
        );
        same(
            Event::AssistantMessage {
                uuid: "a1".into(),
                text: "t".into(),
                tool_calls: vec![ToolCallInfo {
                    id: "c1".into(),
                    name: "read_file".into(),
                    arguments: "{}".into(),
                }],
                perhaps_cut: false,
            },
            r#"{"type":"assistant_message","uuid":"a1","text":"t","tool_calls":[{"id":"c1","name":"read_file","arguments":"{}"}]}"#,
        );
        same(
            Event::AssistantMessage {
                uuid: "a1".into(),
                text: "t".into(),
                tool_calls: Vec::new(),
                perhaps_cut: true,
            },
            r#"{"type":"assistant_message","uuid":"a1","text":"t","tool_calls":[],"perhaps_cut":true}"#,
        );
        same(
            Event::ToolCallStarted {
                call_id: "c1".into(),
                name: "read_file".into(),
                summary: "src/a.rs".into(),
                kind: ToolKind::Client,
            },
            r#"{"type":"tool_call_started","call_id":"c1","name":"read_file","summary":"src/a.rs","kind":"client"}"#,
        );
        same(
            Event::ToolOutputDelta {
                call_id: "c1".into(),
                text: "строка\n".into(),
            },
            r#"{"type":"tool_output_delta","call_id":"c1","text":"строка\n"}"#,
        );
        same(
            Event::ApprovalRequested {
                request_id: 1,
                call_id: Some("c2".into()),
                kind: ApprovalKind::Tool,
                summary: "cargo test".into(),
                risk: Some(Risk::Execute),
                reason: None,
                preview: None,
                agent: None,
                reads_outside: Vec::new(),
                always: None,
            },
            r#"{"type":"approval_requested","request_id":1,"call_id":"c2","kind":"tool","summary":"cargo test","risk":"execute","reason":null,"preview":null}"#,
        );
        same(
            Event::ApprovalRequested {
                request_id: 4,
                call_id: None,
                kind: ApprovalKind::Tool,
                summary: "cargo test".into(),
                risk: None,
                reason: None,
                preview: None,
                agent: Some(AgentQuestion::Call { sandboxed: true }),
                reads_outside: Vec::new(),
                always: None,
            },
            r#"{"type":"approval_requested","request_id":4,"call_id":null,"kind":"tool","summary":"cargo test","risk":null,"reason":null,"preview":null,"agent":{"type":"call","sandboxed":true}}"#,
        );
        same(
            Event::ApprovalRequested {
                request_id: 3,
                call_id: Some("c3".into()),
                kind: ApprovalKind::Tool,
                summary: "a.txt".into(),
                risk: Some(Risk::Edit),
                reason: None,
                preview: Some("--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-x\n+y".into()),
                agent: None,
                reads_outside: Vec::new(),
                always: None,
            },
            r#"{"type":"approval_requested","request_id":3,"call_id":"c3","kind":"tool","summary":"a.txt","risk":"edit","reason":null,"preview":"--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-x\n+y"}"#,
        );
        same(
            Event::ApprovalRequested {
                request_id: 2,
                call_id: None,
                kind: ApprovalKind::ContinueTurn,
                summary: "50".into(),
                risk: None,
                reason: Some("предел раундов".into()),
                preview: None,
                agent: None,
                reads_outside: Vec::new(),
                always: None,
            },
            r#"{"type":"approval_requested","request_id":2,"call_id":null,"kind":"continue_turn","summary":"50","risk":null,"reason":"предел раундов","preview":null}"#,
        );
        same(
            Event::ToolCallFinished {
                call_id: "c1".into(),
                status: CallStatus::Ok,
                output_preview: "1\tfn".into(),
                missing: false,
            },
            r#"{"type":"tool_call_finished","call_id":"c1","status":"ok","output_preview":"1\tfn"}"#,
        );
        same(
            Event::ToolCallFinished {
                call_id: "c1".into(),
                status: CallStatus::Error,
                output_preview: "нет".into(),
                missing: true,
            },
            r#"{"type":"tool_call_finished","call_id":"c1","status":"error","output_preview":"нет","missing":true}"#,
        );
        for (status, name) in [
            (CallStatus::Error, "error"),
            (CallStatus::Timeout, "timeout"),
            (CallStatus::Rejected, "rejected"),
            (CallStatus::Accepted, "accepted"),
        ] {
            assert_eq!(
                serde_json::to_string(&status).unwrap(),
                format!("\"{name}\"")
            );
        }
        same(
            Event::ServerToolProgress {
                name: "mcp__syntax-checker__validate".into(),
            },
            r#"{"type":"server_tool_progress","name":"mcp__syntax-checker__validate"}"#,
        );
        same(
            Event::ServerToolResult {
                call_id: "c1".into(),
                name: "RenameChat".into(),
                status: CallStatus::Ok,
                summary: "ok".into(),
            },
            r#"{"type":"server_tool_result","call_id":"c1","name":"RenameChat","status":"ok","summary":"ok"}"#,
        );
        same(
            Event::PlanUpdated {
                explanation: Some("e".into()),
                items: vec![
                    PlanItem {
                        step: "a".into(),
                        status: PlanStatus::Completed,
                    },
                    PlanItem {
                        step: "b".into(),
                        status: PlanStatus::InProgress,
                    },
                    PlanItem {
                        step: "c".into(),
                        status: PlanStatus::Pending,
                    },
                ],
            },
            r#"{"type":"plan_updated","explanation":"e","items":[{"step":"a","status":"completed"},{"step":"b","status":"in_progress"},{"step":"c","status":"pending"}]}"#,
        );
        same(
            Event::Usage {
                prompt_tokens: 10,
                cached_tokens: 4,
                completion_tokens: 2,
                context_tokens: 12,
                max_context: 384000,
            },
            r#"{"type":"usage","prompt_tokens":10,"cached_tokens":4,"completion_tokens":2,"context_tokens":12,"max_context":384000}"#,
        );
        // Written before `cached_tokens` was kept.
        let old: Event = serde_json::from_str(
            r#"{"type":"usage","prompt_tokens":10,"completion_tokens":2,"context_tokens":12,"max_context":384000}"#,
        )
        .unwrap();
        assert!(
            matches!(
                old,
                Event::Usage {
                    cached_tokens: 0,
                    ..
                }
            ),
            "{old:?}"
        );
        // Without a growth the form is the one of older journals.
        same(
            Event::Budget {
                sliding_5h_percent: 0.5,
                weekly_percent: 1.25,
                sliding_5h_growth: None,
                weekly_growth: None,
            },
            r#"{"type":"budget","sliding_5h_percent":0.5,"weekly_percent":1.25}"#,
        );
        same(
            Event::Budget {
                sliding_5h_percent: 0.5,
                weekly_percent: 1.25,
                sliding_5h_growth: Some(0.25),
                weekly_growth: None,
            },
            r#"{"type":"budget","sliding_5h_percent":0.5,"weekly_percent":1.25,"sliding_5h_growth":0.25}"#,
        );
        same(
            Event::Compacted {
                status: "compact_finished".into(),
            },
            r#"{"type":"compacted","status":"compact_finished"}"#,
        );
        same(
            Event::Warning {
                message: "w".into(),
            },
            r#"{"type":"warning","message":"w"}"#,
        );
        same(
            Event::Notice {
                message: "n".into(),
            },
            r#"{"type":"notice","message":"n"}"#,
        );
        same(
            Event::TurnCompleted {
                last_message_uuid: Some("a9".into()),
                denied_calls: 1,
                executed_calls: 3,
                stopped_by_user: false,
            },
            r#"{"type":"turn_completed","last_message_uuid":"a9","denied_calls":1,"executed_calls":3}"#,
        );
        same(
            Event::TurnCompleted {
                last_message_uuid: None,
                denied_calls: 0,
                executed_calls: 1,
                stopped_by_user: true,
            },
            r#"{"type":"turn_completed","last_message_uuid":null,"denied_calls":0,"executed_calls":1,"stopped_by_user":true}"#,
        );
        same(
            Event::ConversationStarted {
                conversation_uuid: "c1".into(),
            },
            r#"{"type":"conversation_started","conversation_uuid":"c1"}"#,
        );
        same(Event::TurnInterrupted, r#"{"type":"turn_interrupted"}"#);
        same(
            Event::Status {
                context_percent: Some(45.5),
                sliding_5h_percent: Some(12.5),
                weekly_percent: None,
                mode: PermissionMode::AutoEdit,
            },
            r#"{"type":"status","context_percent":45.5,"sliding_5h_percent":12.5,"weekly_percent":null,"mode":"auto-edit"}"#,
        );
        same(
            Event::ResumeFailed {
                conversation_uuid: "c1".into(),
                kind: ErrorKind::NotFound,
                message: "m".into(),
            },
            r#"{"type":"resume_failed","conversation_uuid":"c1","kind":"not_found","message":"m"}"#,
        );
        same(
            Event::Error {
                kind: ErrorKind::Unauthorized,
                message: "m".into(),
                rate_limit: None,
            },
            r#"{"type":"error","kind":"unauthorized","message":"m"}"#,
        );
    }

    #[test]
    fn risks_and_kinds() {
        for (risk, name) in [
            (Risk::ReadOnly, "read_only"),
            (Risk::Edit, "edit"),
            (Risk::Execute, "execute"),
            (Risk::Network, "network"),
        ] {
            assert_eq!(serde_json::to_string(&risk).unwrap(), format!("\"{name}\""));
        }
        assert_eq!(
            serde_json::to_string(&ToolKind::Server).unwrap(),
            "\"server\""
        );
        assert_eq!(
            serde_json::to_string(&ApprovalKind::ServerTool).unwrap(),
            "\"server_tool\""
        );
        assert_eq!(
            serde_json::to_string(&ApprovalKind::ServerToolLimit).unwrap(),
            "\"server_tool_limit\""
        );
    }
}
