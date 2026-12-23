//! What the service reports about a message it stored ([`Diagnostics`]): every report goes to the
//! journal, two kinds are also a warning for the user, each once per turn. The state of the
//! conversation does not depend on it: the next message goes where it would go anyway.

mod text;

use std::mem::replace;

use naparnik_api::{Diagnostics, ToolCall};

use super::{Pending, State};

/// The warnings given in this turn, and the calls a report may name.
#[derive(Debug, Default)]
pub(super) struct Reported {
    reanchored: bool,
    ignored: bool,
    /// The calls answered or dropped last: a report on them comes when they are not pending any more.
    calls: Vec<ToolCall>,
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
        if diagnostics.reanchored && !replace(&mut self.reported.reanchored, true) {
            self.warn(text::REANCHORED.to_owned());
        }
        let ignored = &diagnostics.ignored_tool_call_ids;
        if !ignored.is_empty() && !replace(&mut self.reported.ignored, true) {
            let names = self.reported.names(ignored);
            self.warn(text::calls_ignored(ignored.len(), names.as_deref()));
        }
    }
}
