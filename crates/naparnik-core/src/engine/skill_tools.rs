//! The `!tool(...)` calls of a `.workmate` skill, run by the engine before the skill's message is
//! sent ([`crate::workmate::Expansion::tool_calls`]). The engine decides them with its LIVE
//! permission policy (a `/mode plan` given meanwhile counts, so do the "allow always" rules of
//! the session), runs them with its tool registry, configured limits and read tracker, and
//! answers with the texts. Only what the policy allows without a question runs: a call that
//! would be asked about, or is denied, or is not read-only, becomes a note and a warning; nothing
//! is ever asked.
//!
//! Not an [`crate::protocol::Op`]: the request carries its reply channel, so front ends simply
//! await the answer, and the public JSON format of ops and events (`exec --json`, session logs)
//! does not change. Requests are served between turns: one sent during a turn waits for its end.

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::State;
use crate::permissions::PolicyDecision;
use crate::protocol::{Event, Op, Risk};
use crate::tool::{PathAccess, truncate_for_both};
use crate::workmate::tool_refused;

/// One call: the naparnik tool and its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillToolCall {
    pub tool: String,
    pub arguments: Value,
}

/// The texts of the calls, in call order, and the warnings for the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillToolResults {
    pub results: Vec<String>,
    pub warnings: Vec<String>,
}

/// A request with its reply channel.
#[derive(Debug)]
pub(super) struct Request {
    calls: Vec<SkillToolCall>,
    reply: oneshot::Sender<SkillToolResults>,
}

/// The front end's side ([`super::EngineHandle::skill_tools`]); cheap to clone.
#[derive(Debug, Clone)]
pub struct SkillTools {
    requests: mpsc::UnboundedSender<Request>,
}

impl SkillTools {
    pub(super) fn channel() -> (Self, mpsc::UnboundedReceiver<Request>) {
        let (requests, rx) = mpsc::unbounded_channel();
        (Self { requests }, rx)
    }

    /// Runs `calls` in the engine. An engine that has stopped answers nothing: the results are
    /// empty (each call then shows as "not run"). Dropping the future cancels the calls.
    pub async fn run(&self, calls: Vec<SkillToolCall>) -> SkillToolResults {
        let (reply, answer) = oneshot::channel();
        if self.requests.send(Request { calls, reply }).is_err() {
            return SkillToolResults::default();
        }
        answer.await.unwrap_or_default()
    }
}

/// What [`State::next_op`] got first.
enum Next {
    Op(Option<Op>),
    Skill(Request),
    Tool(Event),
}

impl State {
    /// The next op: one that waited for the end of a turn (journaled when it came), else a new one,
    /// journaled here; the skill tool requests that come before it are served.
    /// `None`: the ops channel is closed. Meanwhile the events of what a stopped call left
    /// running (an agent that saves its work) go to the front end.
    pub(super) async fn next_op(&mut self) -> Option<Op> {
        if let Some(op) = self.queued.pop_front() {
            return Some(op);
        }
        loop {
            let next = tokio::select! {
                biased;
                op = self.ops.recv() => Next::Op(op),
                Some(request) = self.skill_requests.recv() => Next::Skill(request),
                Some(event) = self.tool_events.recv() => Next::Tool(event),
            };
            match next {
                Next::Op(op) => {
                    if let Some(op) = &op {
                        self.record_op(op);
                    }
                    return op;
                }
                Next::Tool(event) => self.on_tool_event(event),
                Next::Skill(request) => self.serve_skill(request).await,
            }
        }
    }

    /// A user-originated op for the journal.
    pub(super) fn record_op(&self, op: &Op) {
        if matches!(
            op,
            Op::UserInput { .. }
                | Op::UserCommand { .. }
                | Op::Approval { .. }
                | Op::SetMode { .. }
                | Op::Compact { .. }
                | Op::Rewind(_)
                | Op::AddDir { .. }
                | Op::NewConversation
                | Op::Rename { .. }
        ) {
            self.journal_write(|sink| sink.op(op));
        }
    }

    /// A dropped reply ends the wait even for a tool that cannot check its token itself.
    async fn serve_skill(&mut self, Request { calls, mut reply }: Request) {
        let cancel = CancellationToken::new();
        tokio::select! {
            biased;
            _ = reply.closed() => cancel.cancel(),
            answer = self.skill_tools(calls, cancel.clone()) => {
                let _ = reply.send(answer);
            }
        }
    }

    /// Decides and runs the calls; see the module docs.
    async fn skill_tools(
        &mut self,
        calls: Vec<SkillToolCall>,
        cancel: CancellationToken,
    ) -> SkillToolResults {
        let mut ctx = self.tool_context(cancel);
        // Only warnings reach the user. Live output has no ToolCallStarted to attach it to.
        let (events, mut received) = mpsc::unbounded_channel();
        ctx.events = Some(events);
        let mut out = SkillToolResults::default();
        for call in calls {
            let tool = self.tools.get(&call.tool).filter(|tool| {
                let risk = tool.risk(&call.arguments, &ctx);
                let paths = tool.paths(&call.arguments, &ctx);
                let summary = tool.summary(&call.arguments, &ctx);
                let decided_as = tool.decided_as(&call.arguments);
                let name = decided_as.as_deref().unwrap_or(&call.tool);
                risk == Risk::ReadOnly
                    && !paths.iter().any(|p| matches!(p, PathAccess::Write(_)))
                    // The tool's own question about this very call: nothing is asked here.
                    && tool.must_ask(&call.arguments, &ctx).is_none()
                    && self
                        .policy
                        .decide(name, risk, &summary, &paths, &self.config.cwd)
                        == PolicyDecision::Allow
            });
            let refusal = match tool {
                Some(_) => self.skill_hook_refusal(&call.tool, &call.arguments).await,
                None => None,
            };
            if let Some((note, warning)) = refusal {
                out.results.push(note);
                out.warnings.push(warning);
                continue;
            }
            match tool {
                Some(tool) => {
                    let tool = self.hooked(&call.tool, tool);
                    let output = tool.run(call.arguments, &ctx).await;
                    while let Ok(event) = received.try_recv() {
                        if let Event::Warning { message } = event {
                            out.warnings.push(message);
                        }
                    }
                    let limit = self.config.limits.max_output_chars;
                    out.results.push(truncate_for_both(&output.text, limit).0);
                }
                None => {
                    let (note, warning) = tool_refused(&call.tool);
                    out.results.push(note);
                    out.warnings.push(warning);
                }
            }
        }
        out
    }
}
