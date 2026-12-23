//! The result of a client call: what the model gets and what the screen shows.

use naparnik_api::{ToolContent, ToolStatus};

use super::{State, TurnStats, preview};
use crate::protocol::{CallStatus, Event};
use crate::tool::{ToolOutcome, ToolOutput, truncate_for_both};

impl State {
    /// The call has run. Its result also carries the news about background commands
    /// ([`crate::background`]), which the screen has got already.
    pub(super) fn finish_run(&mut self, call_id: &str, output: ToolOutput, stats: &mut TurnStats) {
        stats.executed += 1;
        self.host.call_ended(call_id);
        let status = match output.status {
            ToolOutcome::Ok => ToolStatus::Ok,
            ToolOutcome::Error => ToolStatus::Error,
            ToolOutcome::Timeout => ToolStatus::Timeout,
        };
        let limit = self.config.limits.max_output_chars;
        let (mut content, shown) = truncate_for_both(&output.text, limit);
        let shown = output.display.or(shown);
        let (with_rules, mut display) = self.add_rules((call_id, status), content, shown);
        content = with_rules;
        if let Some(note) = self.config.background.notes_for_result() {
            display = display.or_else(|| Some(content.clone()));
            content = format!("{content}\n\n{note}");
        }
        self.finish(call_id, status, Some(content), (display, output.missing));
    }

    /// Records the result of a call and emits [`Event::ToolCallFinished`].
    pub(super) fn finish(
        &mut self,
        call_id: &str,
        status: ToolStatus,
        content: Option<String>,
        (display, missing): (Option<String>, bool),
    ) {
        self.emit(Event::ToolCallFinished {
            call_id: call_id.to_owned(),
            status: call_status(status),
            output_preview: preview(&display.or_else(|| content.clone()).unwrap_or_default()),
            missing,
        });
        self.partial.insert(
            call_id.to_owned(),
            ToolContent {
                tool_call_id: call_id.to_owned(),
                status,
                content,
            },
        );
    }
}

pub(super) fn call_status(status: ToolStatus) -> CallStatus {
    match status {
        ToolStatus::Ok => CallStatus::Ok,
        ToolStatus::Error => CallStatus::Error,
        ToolStatus::Timeout => CallStatus::Timeout,
        ToolStatus::Rejected | ToolStatus::Ignored => CallStatus::Rejected,
        ToolStatus::Accepted => CallStatus::Accepted,
    }
}
