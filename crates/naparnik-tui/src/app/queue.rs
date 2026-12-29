//! Enter while a turn runs, or while the message of a command is being prepared (`workmate.rs`): the
//! text waits in the session's queue ([`naparnik_core::queue`]), shown above the input field. The
//! engine takes messages from it within the turn; what is left goes when the turn has ended, and
//! returns to the input field when the turn (or the command) was stopped.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::queue::{Deliveries, MessageQueue, Queued};
use naparnik_core::session::shown;
use naparnik_core::slash::{AgentsCommand, shell_command};
use ratatui::text::{Line, Span};

use super::lines::truncate;
use super::loops::starts_turn;
use super::{App, AppEffect, Command};
use crate::text;

/// Entries of the queue on the screen: the newest ones (Up takes the last).
const SHOWN: usize = 3;

#[derive(Debug, Default)]
pub(super) struct Queue {
    shared: MessageQueue,
    deliveries: Deliveries,
    /// A turn was started from the queue, the engine has not begun it yet.
    starting: bool,
    /// The user stopped the running turn, possibly after its last engine event was sent.
    interrupting: bool,
}

impl App {
    /// The queue of the session's engine; again after a session switch.
    pub fn set_queue(&mut self, queue: MessageQueue) {
        self.reset_files();
        self.queue = Queue {
            shared: queue,
            ..Queue::default()
        };
    }

    pub(super) fn enqueue(&self, text: String) {
        let entry = match self.parse(&text) {
            // A message of the program's words: the model gets it within the turn.
            Some(Command::Agents(Some(AgentsCommand::Run(request)))) => Queued::Message(request),
            Some(_) => Queued::Command(text),
            None if shell_command(&text).is_some() => Queued::Command(text),
            None => Queued::Message(text),
        };
        self.queue.shared.push_typed(entry, self.typed.clone());
    }

    /// An explicitly kept path is text even if its first character is a slash.
    pub(super) fn submit_path_text(
        &mut self,
        message: String,
        typed: Option<String>,
        fx: &mut Vec<AppEffect>,
    ) {
        if self.is_occupied() {
            self.queue
                .shared
                .push_typed(Queued::Message(message), typed);
        } else {
            self.with_typed(typed, fx, |app, fx| {
                app.echo(&message, fx);
                app.send_at_transcript_tail(message, fx);
            });
        }
    }

    /// Up on an empty field: the newest entry comes back to be edited.
    pub(super) fn edit_queued(&mut self) -> bool {
        // The search of the history has the arrows.
        if !self.input.is_empty() || self.input.is_popup_open() {
            return false;
        }
        let Some(entry) = self.queue.shared.take_last() else {
            return false;
        };
        self.input.bring_back(&[entry.shown().to_owned()]);
        true
    }

    pub(super) fn track_interrupt(&mut self, fx: &[AppEffect]) {
        self.queue.interrupting = self.is_busy()
            && (self.queue.interrupting || fx.contains(&AppEffect::SendOp(Op::Interrupt)));
    }

    /// Preserve the actual answer or error on screen. Only the queue and scheduler
    /// need to know that the user stopped automatic follow-up.
    pub(super) fn follow_up_event<'a>(&self, event: &'a Event) -> &'a Event {
        if self.queue.interrupting
            && matches!(event, Event::TurnCompleted { .. } | Event::Error { .. })
        {
            &Event::TurnInterrupted
        } else {
            event
        }
    }

    /// After the app handled `event`.
    pub(super) fn queue_event(&mut self, event: &Event, fx: &mut Vec<AppEffect>) {
        if let Some(text) = self.queue.deliveries.track(event) {
            self.echo(text, fx);
        }
        match event {
            Event::TurnStarted => self.queue.starting = false,
            Event::TurnCompleted { .. } => self.send_queued(fx),
            Event::TurnInterrupted | Event::Error { .. } => self.return_queued(fx),
            _ => {}
        }
    }

    /// The dialogue goes on with a message from the queue: the end of the turn before it is not
    /// the end of the work; the same while a goal is not met.
    pub(crate) fn goes_on(&self) -> bool {
        self.queue.starting || self.has_goal()
    }

    /// Sends what waited: commands one after another, up to the message or the user's own command
    /// that starts a turn.
    pub(super) fn send_queued(&mut self, fx: &mut Vec<AppEffect>) {
        while let Some((entry, typed)) = self.queue.shared.take_next_typed() {
            match entry {
                // The message already includes any instructions for the model.
                Queued::Message(text) => self.with_typed(typed, fx, |app, fx| {
                    app.echo(shown(&text), fx);
                    app.send_at_transcript_tail(text, fx);
                }),
                Queued::Command(text) => {
                    let leaves = self.leaves_session(&text);
                    self.submit_typed(text, typed, fx);
                    if leaves {
                        self.return_queued(fx);
                        return;
                    }
                }
            }
            self.queue.starting = fx.iter().any(starts_turn);
            if self.queue.starting || self.is_workmate_pending() {
                return;
            }
        }
    }

    /// `text` is a command that leaves the session or the place in it.
    pub(super) fn leaves_session(&self, text: &str) -> bool {
        matches!(
            self.parse(text),
            Some(Command::Resume(_) | Command::Rewind | Command::Fork | Command::Quit)
        )
    }

    /// Puts the waiting messages into the input field, in front of a draft. Commands do not mix
    /// with them (a command takes the whole text), so they are only named; one alone comes back.
    pub(super) fn return_queued(&mut self, fx: &mut Vec<AppEffect>) {
        let entries = self.queue.shared.take_all();
        let alone = entries.len() == 1 && self.input.is_empty();
        let (mut texts, mut dropped) = (Vec::new(), Vec::new());
        for entry in entries {
            let text = entry.shown().to_owned();
            if is_command(&entry) && !alone {
                dropped.push(text);
            } else {
                texts.push(text);
            }
        }
        for command in dropped {
            let note = format!("{} {command}", text::QUEUE_COMMAND_DROPPED);
            self.note(&note, self.theme.warning(), fx);
        }
        if !texts.is_empty() {
            self.input.bring_back(&texts);
        }
    }

    /// The rows above the input field; none while a dialog needs the room and the keyboard.
    pub(super) fn queue_lines(&self, width: u16) -> Vec<Line<'static>> {
        if self.dialog_open() {
            return Vec::new();
        }
        let (count, shown) = self.queue.shared.preview(SHOWN, usize::from(width) + 1);
        if count == 0 {
            return Vec::new();
        }
        let style = self.theme.dim();
        let row = |text: String| truncate(Line::from(Span::styled(text, style)), width);
        std::iter::once(row(text::queue_header(count)))
            .chain(shown.iter().map(|entry| {
                let text = sanitize(entry).replace('\n', text::APPROVAL_LINE_BREAK);
                row(format!("  › {text}"))
            }))
            .collect()
    }
}

/// The user typed a command: also `/agents run`, which waits as the message it stands for.
fn is_command(entry: &Queued) -> bool {
    matches!(entry, Queued::Command(_)) || entry.shown() != entry.text()
}

#[cfg(test)]
mod tests;
