//! What the service reports about a message it stored ([`Diagnostics`]): every report goes to the
//! journal, two kinds are also a warning for the user, each once per turn. The state of the
//! conversation does not depend on it: the next message goes where it would go anyway.
//!
//! One report is expected and gives no warning: the first message after an answer the user stopped.
//! The service may have kept something of that answer, which the program cannot know, and puts the
//! message behind it. The echo of the message is the new leaf, so the next ones follow it there.

mod text;

use std::mem::replace;

use naparnik_api::{Diagnostics, ToolCall};

use super::recover::Sent;
use super::{Pending, State, Stop};

/// The warnings given in this turn, and the calls a report may name.
#[derive(Debug, Default)]
pub(super) struct Reported {
    reanchored: bool,
    ignored: bool,
    /// The calls answered or dropped last: a report on them comes when they are not pending any more.
    calls: Vec<ToolCall>,
    /// The user stopped the last answer; forgotten after the next message has been answered.
    pub(super) stopped: Option<Stopped>,
}

/// An answer the user stopped.
#[derive(Debug)]
pub(super) struct Stopped {
    /// The last message the program knew then: the next one is sent under it.
    pub(super) leaf: Option<String>,
}

impl Reported {
    pub(super) fn new_turn(&mut self) {
        self.reanchored = false;
        self.ignored = false;
    }

    pub(super) fn closed(&mut self, pending: Option<Pending>) {
        if let Some(pending) = pending {
            self.calls = pending.calls;
        }
    }

    /// The message was sent under the place of a stopped answer and went behind what the service
    /// has there.
    fn follows_stopped(&self, report: &Diagnostics) -> bool {
        self.stopped.as_ref().is_some_and(|stopped| {
            report.branch_tail.is_some()
                && report.branch_tail != report.anchor
                && report.anchor == stopped.leaf
        })
    }

    /// The names of the tools the calls `ids` are of, without repeats; `None` when a call is not
    /// known.
    fn names(&self, ids: &[String]) -> Option<Vec<&str>> {
        let mut names = Vec::new();
        for id in ids {
            let call = self.calls.iter().find(|call| &call.id == id)?;
            if !names.contains(&call.name.as_str()) {
                names.push(call.name.as_str());
            }
        }
        Some(names)
    }
}

impl State {
    pub(super) fn on_diagnostics(&mut self, diagnostics: &Diagnostics) {
        self.journal_write(|sink| sink.diagnostics(diagnostics));
        let moved = diagnostics.reanchored && !self.reported.follows_stopped(diagnostics);
        if moved && !replace(&mut self.reported.reanchored, true) {
            self.warn(text::REANCHORED.to_owned());
        }
        let ignored = &diagnostics.ignored_tool_call_ids;
        if !ignored.is_empty() && !replace(&mut self.reported.ignored, true) {
            let names = self.reported.names(ignored);
            self.warn(text::calls_ignored(ignored.len(), names.as_deref()));
        }
    }

    /// [`State::race`] for a part of the answer to `sent`. When it is stopped, the text shown so far
    /// goes to the journal: no message with it will come.
    pub(super) async fn race_answer<F: Future>(
        &mut self,
        part: F,
        sent: &Sent,
    ) -> Result<F::Output, Stop> {
        let part = self.race(part).await;
        if part.is_err() {
            self.reported.stopped = Some(Stopped {
                leaf: self.leaf.clone(),
            });
            self.journal_write(|sink| sink.cut_answer(sent.shown()));
        }
        part
    }
}
