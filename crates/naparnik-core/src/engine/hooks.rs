//! Where the engine runs the hooks ([`crate::hooks`]). An interrupt stops a running hook like
//! any other step of the turn.

use std::sync::Arc;

use async_trait::async_trait;
use naparnik_api::ToolCall;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::client_call::parse_arguments;
use super::closing::Started;
use super::{State, Stop, ToolQuestion};
use crate::config::HookEvent;
use crate::hooks::{HookAnswer, HookCall, HookRunner};
use crate::permissions::PolicyDecision;
use crate::protocol::{Event, Op, Risk};
use crate::tool::{Tool, ToolContext, ToolOutput, ToolSpec};
use crate::{model_text, text};

/// These tools only pass a question of the model to the user: refusing one would answer it.
const ANSWERED_BY_THE_USER: [&str; 2] = ["ask_user", "present_plan"];

impl State {
    /// The hooks, if one is for `call`.
    fn hooks_for(&self, call: &HookCall) -> Option<Arc<dyn HookRunner>> {
        let hooks = self.config.hooks.as_ref()?;
        hooks
            .wants(call.event, call.tool.as_deref())
            .then(|| Arc::clone(hooks))
    }

    async fn run_hooks(&mut self, call: HookCall) -> Result<HookAnswer, Stop> {
        let Some(hooks) = self.hooks_for(&call) else {
            return Ok(HookAnswer::default());
        };
        let ctx = self.tool_context(CancellationToken::new());
        self.race(async move { hooks.run(call, &ctx).await }).await
    }

    /// Runs the hooks beside the engine: nothing waits for them. They stop with the engine.
    fn inform(&mut self, call: HookCall) {
        let Some(hooks) = self.hooks_for(&call) else {
            return;
        };
        while self.informed.try_join_next().is_some() {}
        let ctx = self.tool_context(CancellationToken::new());
        self.informed.spawn(async move {
            hooks.run(call, &ctx).await;
        });
    }

    /// What was typed meanwhile waits for the hooks; an interrupt gives them up.
    pub(super) async fn session_started(&mut self) {
        if let Err(Stop::Interrupted) = self.run_hooks(HookCall::session_start()).await {
            self.cancel_queued_compactions();
        }
    }

    /// Each compaction needs its own completion event, even before it starts.
    fn cancel_queued_compactions(&mut self) {
        let before = self.queued.len();
        self.queued.retain(|op| !matches!(op, Op::Compact { .. }));
        for _ in self.queued.len()..before {
            self.warn(text::COMPACT_INTERRUPTED.to_owned());
        }
    }

    /// What the hooks add to the user's message `input`; empty: nothing. They run once for a
    /// message: when it is sent again, it gets what they said the first time.
    pub(super) async fn message_hooks(&mut self, input: &str) -> Result<String, Stop> {
        // The words of a concluding turn are the program's.
        if self.closing {
            return Ok(String::new());
        }
        let text = match self.steer.hooked(input) {
            Some(text) => text,
            None => {
                let answer = self.run_hooks(HookCall::user_message(input)).await?;
                let text = answer.texts.join("\n");
                self.steer.keep_hooked(input, &text);
                text
            }
        };
        if text.is_empty() {
            return Ok(String::new());
        }
        self.emit(Event::Notice {
            message: text::hook_added_text(text.chars().count()),
        });
        Ok(model_text::hook_note(&text))
    }

    /// Why the hooks refuse a call the policy let through: for the model and for the screen.
    async fn hook_refusal(
        &mut self,
        tool: &str,
        arguments: &Value,
    ) -> Result<Option<(String, String)>, Stop> {
        if ANSWERED_BY_THE_USER.contains(&tool) {
            return Ok(None);
        }
        let call = HookCall::before_tool(tool, arguments);
        Ok(refusal_texts(self.run_hooks(call).await?))
    }

    /// [`Self::hook_refusal`] of a call unless the policy, which knows it as `name`, refuses it anyway.
    pub(super) async fn client_hook_refusal(
        &mut self,
        decision: &PolicyDecision,
        name: &str,
        arguments: &Value,
    ) -> Result<Option<(String, String)>, Stop> {
        if matches!(decision, PolicyDecision::Deny { .. }) {
            return Ok(None);
        }
        self.hook_refusal(name, arguments).await
    }

    /// [`Self::hook_refusal`] of a server call; arguments that are not JSON go as a string.
    pub(super) async fn server_hook_refusal(
        &mut self,
        call: &ToolCall,
    ) -> Result<Option<(String, String)>, Stop> {
        let arguments = parse_arguments(&call.arguments)
            .unwrap_or_else(|_| Value::String(call.arguments.clone()));
        self.hook_refusal(&call.name, &arguments).await
    }

    /// The same between turns (the `!tool(...)` calls of a skill), where ops wait. `&mut`: a
    /// shared state cannot be held over an await (it is not `Sync`).
    pub(super) async fn skill_hook_refusal(
        &mut self,
        tool: &str,
        arguments: &Value,
    ) -> Option<(String, String)> {
        let call = HookCall::before_tool(tool, arguments);
        let hooks = self.hooks_for(&call)?;
        let ctx = self.tool_context(CancellationToken::new());
        refusal_texts(hooks.run(call, &ctx).await)
    }

    /// `tool` followed by the hooks after the call the policy knows as `name`, if there are any.
    pub(super) fn hooked(&self, name: &str, tool: Arc<dyn Tool>) -> Arc<dyn Tool> {
        let hooks = self.config.hooks.as_ref();
        match hooks.filter(|h| h.wants(HookEvent::AfterTool, Some(name))) {
            Some(hooks) => Arc::new(Hooked {
                inner: tool,
                name: name.to_owned(),
                hooks: Arc::clone(hooks),
                started: self.started.clone(),
            }),
            None => tool,
        }
    }

    /// Returns whether the user interrupted the hook. An already interrupted turn
    /// does not wait for hooks.
    pub(super) async fn turn_ended(&mut self, result: &Result<(), Stop>) -> bool {
        let status = match result {
            Ok(()) | Err(Stop::Declined(_)) => "completed",
            Err(Stop::Interrupted) => {
                self.inform(HookCall::turn_end("interrupted"));
                return false;
            }
            Err(Stop::Api(_)) => "error",
        };
        matches!(
            self.run_hooks(HookCall::turn_end(status)).await,
            Err(Stop::Interrupted)
        )
    }

    /// `question` is about to be shown.
    pub(super) fn question_hooks(&mut self, question: &ToolQuestion) {
        let reason = question.reason.as_deref();
        self.inform(match &question.user {
            Some(asked) => HookCall::model_question(asked),
            None => HookCall::question(question.kind, &question.summary, reason),
        });
    }
}

fn refusal_texts(answer: HookAnswer) -> Option<(String, String)> {
    let refusal = answer.refusal?;
    Some((
        model_text::hook_denied(&refusal.model),
        text::hook_denied(&refusal.screen),
    ))
}

/// A tool whose result ends with the notes of the hooks after the call. Only runs an allowed
/// call: what the policy asks a tool is asked before.
struct Hooked {
    inner: Arc<dyn Tool>,
    name: String,
    hooks: Arc<dyn HookRunner>,
    started: Started,
}

#[async_trait]
impl Tool for Hooked {
    fn spec(&self) -> ToolSpec {
        self.inner.spec()
    }

    fn risk(&self, args: &Value, ctx: &ToolContext) -> Risk {
        self.inner.risk(args, ctx)
    }

    fn summary(&self, args: &Value, ctx: &ToolContext) -> String {
        self.inner.summary(args, ctx)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let mut output = self.inner.run(args.clone(), ctx).await;
        let call = HookCall::after_tool(&self.name, &args, &output);
        // The user's "yes" to a command without the sandbox is not about the hook.
        let ctx = ToolContext {
            unsandboxed: false,
            ..ctx.clone()
        };
        let hook = self.hooks.run(call, &ctx);
        let answer = self
            .started
            .during_hook(ctx.call_id.as_deref(), &output, hook)
            .await;
        let texts = answer.texts;
        if !texts.is_empty() {
            let text = texts.join("\n");
            let display = output.display.get_or_insert_with(|| output.text.clone());
            display.push_str(&format!("\n\n{}\n{text}\n", text::HOOK_NOTE));
            output.text.push_str(&model_text::hook_note(&text));
        }
        output
    }
}
