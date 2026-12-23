//! The choice "всегда" of a client tool's question: the rule it names comes from the engine.

use naparnik_core::protocol::{ApprovalKind, Risk};
use ratatui::text::Line;

use super::{ApprovalPrompt, Choice};
use crate::app::lines::{wrap_all, wrap_words};

impl ApprovalPrompt {
    /// The same dialog of a client tool's question with the rule "всегда" saves; `None`: not
    /// offered.
    #[must_use]
    pub fn always_for(mut self, rule: Option<String>) -> Self {
        if self.kind == ApprovalKind::Tool {
            self.always = rule;
        }
        self
    }

    /// The label of a choice; only what "всегда" means for agents or a file takes several rows.
    pub(super) fn label_rows(&self, choice: Choice, label: String, width: u16) -> Vec<String> {
        if choice != Choice::Always {
            return vec![label];
        }
        if self.agents_always().is_some() {
            return wrap_words(&label, width);
        }
        if !matches!(self.risk, Some(Risk::ReadOnly | Risk::Edit)) {
            return vec![label];
        }
        let rows = wrap_all(vec![Line::from(label)], width);
        rows.iter().map(ToString::to_string).collect()
    }
}
