//! The mode of a policy and its changes, and the consent to agents without questions.

use super::{PermissionPolicy, PolicyDecision};
use crate::config::{AgentConsent, PermissionMode};

impl PolicyDecision {
    /// A question that is not about a read outside the project.
    pub(crate) fn ask(reason: Option<String>) -> Self {
        Self::Ask {
            reason,
            reads_outside: Vec::new(),
        }
    }
}

impl PermissionPolicy {
    pub fn mode(&self) -> PermissionMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: PermissionMode) {
        self.mode = mode;
    }

    /// The policy with the saved consent to agents without questions.
    #[must_use]
    pub fn with_agents(mut self, consent: Option<AgentConsent>) -> Self {
        self.agents = consent;
        self
    }

    /// The consent given, in whatever mode.
    pub fn agents(&self) -> Option<AgentConsent> {
        self.agents
    }

    /// Adds a consent; a wider one stays.
    pub fn allow_agents(&mut self, consent: AgentConsent) {
        self.agents = self.agents.max(Some(consent));
    }

    /// Withdraws the consent.
    pub fn ask_about_agents(&mut self) {
        self.agents = None;
    }

    /// Agents that need `consent` start and work without questions now; never in `plan`.
    pub fn agents_free(&self, consent: AgentConsent) -> bool {
        self.mode != PermissionMode::Plan && self.agents >= Some(consent)
    }
}
