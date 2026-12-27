//! One engine's server choices and consecutive automatic acceptances.
use std::collections::HashSet;

use crate::config::ServerToolsSettings;
use crate::permissions::PermissionPolicy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Accept,
    AcceptListed,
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

    pub(crate) fn decide(&self, policy: &PermissionPolicy, name: &str) -> Decision {
        if policy.skips_confirmations() && !self.configured.always_ask {
            return Decision::Accept;
        }
        let listed =
            self.configured.auto_accept.iter().any(|n| n == name) || self.session.contains(name);
        self.listed(listed)
    }

    pub(crate) fn resource(&self, attached: bool) -> Decision {
        self.listed(attached && !self.configured.always_ask)
    }

    fn listed(&self, listed: bool) -> Decision {
        let limit = self.configured.max_auto_accept_in_row;
        if listed && self.in_row < limit {
            return Decision::AcceptListed;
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

    /// Called only after the hooks let the call through. Skipping confirmations costs no slot.
    pub(crate) fn accept_after_hooks(&mut self, decision: Decision) -> bool {
        match decision {
            Decision::AcceptListed => {
                self.in_row += 1;
                true
            }
            Decision::Accept => true,
            Decision::Reject | Decision::Ask | Decision::Limit(_) => false,
        }
    }

    pub(crate) fn can_remember(&self) -> bool {
        self.configured.max_auto_accept_in_row > 0
    }

    pub(crate) fn reset(&mut self) {
        self.in_row = 0;
    }

    pub(crate) fn remember(&mut self, name: String) {
        self.session.insert(name);
    }
}
