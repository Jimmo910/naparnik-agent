//! Hooks (`[[hooks]]` of the settings, [`crate::config::Hook`]): the user's commands on events
//! of a session. Here is what the engine knows of them: the events with their data
//! ([`HookCall`]), what may come back ([`HookAnswer`]) and who runs them ([`HookRunner`],
//! `naparnik-tools::hooks`).
//!
//! A hook only narrows: the permission policy decides first, a refused call reaches no hook, and
//! nothing a hook says allows a call, answers a question or changes arguments.

use async_trait::async_trait;
use serde_json::{Map, Value, json};

use crate::config::HookEvent;
use crate::protocol::ApprovalKind;
use crate::sandbox::Refusal;
use crate::tool::{ToolContext, ToolOutcome, ToolOutput, known_names, truncate_middle};
use crate::user_question::UserQuestion;

/// The most characters of a tool's result an `after_tool` hook gets.
pub const HOOK_OUTPUT_CHARS: usize = 4000;

/// An event with its data.
#[derive(Debug, Clone, PartialEq)]
pub struct HookCall {
    pub event: HookEvent,
    /// The tool the event is about, by the name the policy knows the call by
    /// ([`crate::tool::Tool::decided_as`]): a hook is for it if its pattern matches one of the
    /// [`crate::tool::known_names`]. The hook itself gets the tool's own name (`data`).
    pub tool: Option<String>,
    /// The fields of the hook's input that belong to the event.
    pub data: Map<String, Value>,
}

/// The name of the tool the model called.
fn own_name(tool: &str) -> &str {
    known_names(tool).next().unwrap_or(tool)
}

impl HookCall {
    fn new(event: HookEvent, tool: Option<&str>, data: Value) -> Self {
        let data = match data {
            Value::Object(data) => data,
            _ => Map::new(),
        };
        Self {
            event,
            tool: tool.map(str::to_owned),
            data,
        }
    }

    pub fn session_start() -> Self {
        Self::new(HookEvent::SessionStart, None, Value::Null)
    }

    pub fn user_message(text: &str) -> Self {
        Self::new(HookEvent::UserMessage, None, json!({"text": text}))
    }

    /// `tool`: the name the policy knows the call by; the same in [`Self::after_tool`].
    pub fn before_tool(tool: &str, arguments: &Value) -> Self {
        let data = json!({"tool": own_name(tool), "arguments": arguments});
        Self::new(HookEvent::BeforeTool, Some(tool), data)
    }

    pub fn after_tool(tool: &str, arguments: &Value, output: &ToolOutput) -> Self {
        let status = match output.status {
            ToolOutcome::Ok => "ok",
            ToolOutcome::Error => "error",
            ToolOutcome::Timeout => "timeout",
        };
        let data = json!({
            "tool": own_name(tool),
            "arguments": arguments,
            "status": status,
            "output": truncate_middle(&output.text, HOOK_OUTPUT_CHARS),
        });
        Self::new(HookEvent::AfterTool, Some(tool), data)
    }

    /// `status`: `completed`, `interrupted` or `error`.
    pub fn turn_end(status: &str) -> Self {
        Self::new(HookEvent::TurnEnd, None, json!({"status": status}))
    }

    pub fn question(kind: ApprovalKind, summary: &str, reason: Option<&str>) -> Self {
        let data = json!({"kind": kind, "summary": summary, "reason": reason});
        Self::new(HookEvent::Question, None, data)
    }

    /// A question of the model's own; `kind`: `plan` or `choice`.
    pub fn model_question(question: &UserQuestion) -> Self {
        let kind = match question {
            UserQuestion::Plan { .. } => "plan",
            UserQuestion::Choice { .. } => "choice",
        };
        let summary = truncate_middle(question.body(), HOOK_OUTPUT_CHARS);
        let data = json!({"kind": kind, "summary": summary, "reason": null});
        Self::new(HookEvent::Question, None, data)
    }
}

/// What the hooks of one event said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookAnswer {
    /// Only for [`HookEvent::BeforeTool`]: the call must not run. A hook's own
    /// words go to the model and to the screen as they are.
    pub refusal: Option<Refusal>,
    /// Only for [`HookEvent::UserMessage`] and [`HookEvent::AfterTool`]: texts for the model.
    pub texts: Vec<String>,
}

/// Runs the hooks of a session.
#[async_trait]
pub trait HookRunner: Send + Sync {
    /// Some hook is for this event (of this tool, [`HookCall::tool`]).
    fn wants(&self, event: HookEvent, tool: Option<&str>) -> bool;

    /// Runs the hooks of the event one after another, in the project and the sandbox of `ctx`; a
    /// hook that fails becomes a warning. Dropping the future stops the running one.
    async fn run(&self, call: HookCall, ctx: &ToolContext) -> HookAnswer;
}
