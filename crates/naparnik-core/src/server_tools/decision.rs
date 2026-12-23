//! One engine's server choices and consecutive automatic acceptances.
use std::collections::HashSet;

use crate::config::ServerToolsSettings;
use crate::permissions::PermissionPolicy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Accept,
    Reject,
    Ask,
    Limit(u32),
}

pub(crate) struct Decisions {
    configured: ServerToolsSettings,
    session: HashSet<String>,
    in_row: u32,
    non_interactive: bool,
}

impl Decisions {
    pub(crate) fn new(configured: ServerToolsSettings, non_interactive: bool) -> Self {
        Self {
            configured,
            session: HashSet::new(),
            in_row: 0,
            non_interactive,
        }
    }

    pub(crate) fn decide(&mut self, policy: &PermissionPolicy, name: &str) -> Decision {
        if policy.skips_confirmations() && !self.configured.always_ask {
            return Decision::Accept;
        }
        let listed =
            self.configured.auto_accept.iter().any(|n| n == name) || self.session.contains(name);
        let limit = self.configured.max_auto_accept_in_row;
        if listed && self.in_row < limit {
            self.in_row += 1;
            return Decision::Accept;
        }
        if self.non_interactive {
            return Decision::Reject;
        }
        // Zero disables automatic acceptance. It asks the ordinary question.
        if listed && limit > 0 {
            Decision::Limit(limit)
        } else {
            Decision::Ask
        }
    }

    pub(crate) fn reset(&mut self) {
        self.in_row = 0;
    }

    pub(crate) fn remember(&mut self, name: String) {
        self.session.insert(name);
    }
}
