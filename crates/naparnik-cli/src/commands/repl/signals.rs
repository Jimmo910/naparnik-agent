//! What the line dialogue takes from every event: the facts `/status` shows, and the window title
//! and bell of [`naparnik_tui::notify`] (only with stdout on a terminal).

use std::io::IsTerminal as _;

use naparnik_core::config::SystemEnv;
use naparnik_core::protocol::Event;
use naparnik_tui::notify::{LineSignals, Notifier};

use super::{LastStatus, Repl};
use crate::context::Context;

/// The title and the bell of this run.
pub(super) fn start(ctx: &Context) -> LineSignals {
    let notify = ctx.config.settings.tui.notify;
    let root = &ctx.config.project_root;
    let terminal = std::io::stdout().is_terminal();
    LineSignals::stdout(terminal.then(|| Notifier::new(notify, &SystemEnv, root)))
}

/// Context belongs to the conversation, both limits to the key.
pub(super) fn clear_context(status: &mut Option<LastStatus>) {
    if let Some((context, _, _)) = status {
        *context = None;
    }
}

fn observe_status(status: &mut Option<LastStatus>, event: &Event) {
    match event {
        Event::Status {
            context_percent,
            sliding_5h_percent,
            weekly_percent,
            ..
        } => *status = Some((*context_percent, *sliding_5h_percent, *weekly_percent)),
        Event::Compacted { .. } => clear_context(status),
        _ => {}
    }
}

impl Repl {
    /// The next turn starts by itself: with a message of the queue, or for the goal.
    fn goes_on(&self) -> bool {
        self.session.handle.queue.goes_on() || self.loops.has_goal()
    }

    /// Before the prompt: the work has ended, unless it goes on.
    pub(super) fn signal_idle(&mut self) {
        if !self.goes_on() {
            self.signals.idle(super::now());
        }
    }

    /// Keeps what `/status` shows (the conversation and the last status of the session) and tells the
    /// title and the bell about the turn.
    pub(super) fn observe(&mut self, event: &Event) {
        self.signals.event(event, self.goes_on(), super::now());
        naparnik_core::context_report::LastUsage::track(&mut self.usage, event);
        observe_status(&mut self.status, event);
        match event {
            Event::SessionStarted {
                conversation_uuid, ..
            } => self.conversation.clone_from(conversation_uuid),
            Event::ConversationStarted { conversation_uuid } => {
                self.conversation = Some(conversation_uuid.clone());
            }
            Event::ResumeFailed { .. } => self.conversation = None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observing_compaction_keeps_both_limits_for_loops() {
        let mut status = None;
        let reading = Event::Status {
            context_percent: Some(85.0),
            sliding_5h_percent: Some(98.0),
            weekly_percent: Some(3.0),
            mode: naparnik_core::config::PermissionMode::Ask,
        };
        observe_status(&mut status, &reading);
        assert_eq!(status, Some((Some(85.0), Some(98.0), Some(3.0))));
        let compacted = Event::Compacted {
            status: "compact_finished".into(),
        };
        observe_status(&mut status, &compacted);
        assert_eq!(status, Some((None, Some(98.0), Some(3.0))));
    }
}
