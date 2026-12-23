//! What the line dialogue takes from every event: the facts `/status` shows, and the window title
//! and bell of [`naparnik_tui::notify`] (only with stdout on a terminal).

use std::io::IsTerminal as _;

use naparnik_core::config::SystemEnv;
use naparnik_core::protocol::Event;
use naparnik_tui::notify::{LineSignals, Notifier};

use super::Repl;
use crate::context::Context;

/// The title and the bell of this run.
pub(super) fn start(ctx: &Context) -> LineSignals {
    let notify = ctx.config.settings.tui.notify;
    let root = &ctx.config.project_root;
    let terminal = std::io::stdout().is_terminal();
    LineSignals::stdout(terminal.then(|| Notifier::new(notify, &SystemEnv, root)))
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
        match event {
            Event::SessionStarted {
                conversation_uuid, ..
            } => self.conversation.clone_from(conversation_uuid),
            Event::ConversationStarted { conversation_uuid } => {
                self.conversation = Some(conversation_uuid.clone());
            }
            Event::ResumeFailed { .. } => self.conversation = None,
            Event::Status {
                context_percent,
                sliding_5h_percent,
                weekly_percent,
                ..
            } => {
                self.status = Some((*context_percent, *sliding_5h_percent, *weekly_percent));
            }
            _ => {}
        }
    }
}
