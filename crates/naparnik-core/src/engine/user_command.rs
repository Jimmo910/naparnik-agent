//! `!command` ([`Op::UserCommand`](crate::protocol::Op::UserCommand)): a command the user typed.
//! It runs through `run_command` (process tree, output limit, encoding, timeout, the sandbox
//! setting) with no question and no permission rule: those judge the calls of the model. The front
//! end sees it as a turn with one call named [`SHELL_CALL`]; an interrupt stops the command and
//! keeps the output it has. The command and the result go to the model with the next message the
//! server takes. The hooks and `/rewind` are about the calls of the model: not run, not recorded.

use std::pin::pin;

use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::results::call_status;
use super::{State, preview};
use crate::model_text;
use crate::protocol::{Event, ToolKind};
use crate::slash::SHELL_CALL;
use crate::tool::{ToolOutcome, ToolOutput, truncate_for_both};

const RUN_COMMAND: &str = "run_command";

impl State {
    pub(super) async fn user_command(&mut self, command: &str) {
        self.emit(Event::TurnStarted);
        self.next_request_id += 1;
        let call_id = format!("user-{}", self.next_request_id);
        self.emit(Event::ToolCallStarted {
            call_id: call_id.clone(),
            name: SHELL_CALL.to_owned(),
            summary: command.to_owned(),
            kind: ToolKind::Client,
        });
        let (output, interrupted) = self.run_user_command(command, &call_id).await;
        let limit = self.config.limits.max_output_chars;
        let (content, shown) = truncate_for_both(&output.text, limit);
        self.user_context
            .push(model_text::user_command(command, &content));
        let status = match output.status {
            ToolOutcome::Ok => naparnik_api::ToolStatus::Ok,
            ToolOutcome::Error => naparnik_api::ToolStatus::Error,
            ToolOutcome::Timeout => naparnik_api::ToolStatus::Timeout,
        };
        // The whole output, not [`preview`]: the user asked to see it.
        let screen = output.display.map(|d| preview(&d)).or(shown);
        self.emit(Event::ToolCallFinished {
            call_id,
            status: call_status(status),
            output_preview: screen.unwrap_or(content),
            missing: false,
        });
        self.emit(if interrupted {
            Event::TurnInterrupted
        } else {
            Event::TurnCompleted {
                last_message_uuid: self.leaf.clone(),
                denied_calls: 0,
                executed_calls: 0,
                stopped_by_user: false,
            }
        });
    }

    /// The command's result and whether an interrupt stopped it.
    async fn run_user_command(&mut self, command: &str, call_id: &str) -> (ToolOutput, bool) {
        let Some(tool) = self.tools.get(RUN_COMMAND) else {
            return (ToolOutput::error(model_text::NO_RUN_COMMAND), false);
        };
        let cancel = CancellationToken::new();
        let mut ctx = self.tool_context(cancel.clone());
        ctx.call_id = Some(call_id.to_owned());
        // Nobody to ask: the hint after a sandbox denial must not offer to run it unsandboxed.
        ctx.unsandboxed_asks = false;
        ctx.host = None;
        let mut run = pin!(tool.run(json!({"command": command}), &ctx));
        let mut interrupted = false;
        let output = loop {
            tokio::select! {
                biased;
                // Not read after the interrupt: the command is being stopped, later ops wait.
                op = self.ops.recv(), if !interrupted => {
                    if self.on_op_in_turn(op) {
                        interrupted = true;
                        cancel.cancel();
                    }
                }
                Some(event) = self.tool_events.recv() => self.on_tool_event(event),
                output = &mut run => break output,
            }
        };
        self.forward_tool_events();
        (output, interrupted)
    }
}
