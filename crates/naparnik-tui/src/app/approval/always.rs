//! The engine names the rule or server tool that "всегда" remembers.

use naparnik_core::protocol::{ApprovalKind, Risk};
use naparnik_core::server_tools;
use ratatui::text::Line;

use super::{ApprovalPrompt, Choice};
use crate::app::lines::{wrap_all, wrap_words};
use crate::text;

impl ApprovalPrompt {
    /// A server tool is remembered by the session or by the agent that asked.
    #[must_use]
    pub fn always_for(mut self, always: Option<String>) -> Self {
        self.always = match self.kind {
            ApprovalKind::Tool => always,
            ApprovalKind::ServerTool => always.map(|name| {
                let name = server_tools::display_name(&name);
                let scope = if self.agent.is_some() {
                    text::APPROVAL_THIS_AGENT
                } else {
                    text::APPROVAL_THIS_SESSION
                };
                format!("{name} {scope}")
            }),
            _ => None,
        };
        self
    }

    /// The label of a choice; only what "всегда" means for agents or a file takes several rows.
    pub(super) fn label_rows(&self, choice: Choice, label: String, width: u16) -> Vec<String> {
        if choice != Choice::Always {
            return vec![label];
        }
        if self.agents_always().is_some()
            || (self.kind == ApprovalKind::ServerTool && self.agent.is_some())
        {
            return wrap_words(&label, width);
        }
        if !matches!(self.risk, Some(Risk::ReadOnly | Risk::Edit)) {
            return vec![label];
        }
        let rows = wrap_all(vec![Line::from(label)], width);
        rows.iter().map(ToString::to_string).collect()
    }
}
