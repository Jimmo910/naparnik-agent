//! The answers to questions about agents that hold for later ones: "always" for all agents of the
//! project ([`AgentQuestion::consent`]) until it is withdrawn, and a plain "yes" for the same
//! question within the turn ([`QuestionKey`]).

use std::path::PathBuf;
use std::sync::Arc;

use super::State;
use crate::config::{AgentConsent, PermissionMode};
use crate::protocol::{AgentQuestion, Decision, Event};
use crate::text;

/// Saves the consent to agents without questions, or withdraws the saved one (`None`); why it
/// failed.
pub type PersistAgentsFn = Arc<dyn Fn(Option<AgentConsent>) -> Result<(), String> + Send + Sync>;

/// Questions of agents with equal keys are one question: a plain "yes" answers all of them until
/// the turn ends. Only for an ordinary command, a read outside the project and the start of an
/// agent, never for a dangerous command or a run without the sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionKey {
    pub tool: String,
    /// The whole command, the resolved paths read, or all arguments of the start.
    pub what: String,
    /// Empty for a read: its paths are absolute.
    pub cwd: PathBuf,
    /// Without the name of the agent that asks.
    pub reason: Option<String>,
}

impl State {
    /// An answer given before covers this question. In `plan` nothing does.
    pub(super) fn answered_before(
        &self,
        agent: Option<AgentQuestion>,
        key: Option<&QuestionKey>,
    ) -> bool {
        let consent = agent.and_then(AgentQuestion::consent);
        consent.is_some_and(|consent| self.policy.agents_free(consent))
            || (self.policy.mode() != PermissionMode::Plan
                && key.is_some_and(|key| self.host.agreed.contains(key)))
    }

    /// Keeps what the user's answer says about later questions; returns the answer to this one.
    pub(super) fn remember_answer(
        &mut self,
        decision: Decision,
        agent: Option<AgentQuestion>,
        key: Option<QuestionKey>,
    ) -> Decision {
        match (decision, agent.and_then(AgentQuestion::consent)) {
            (Decision::AllowAlways, Some(consent)) => {
                self.allow_agents(consent);
                Decision::Allow
            }
            (Decision::Allow, _) => {
                self.host.agreed.extend(key);
                Decision::Allow
            }
            (other, _) => other,
        }
    }

    fn allow_agents(&mut self, consent: AgentConsent) {
        self.policy.allow_agents(consent);
        self.publish_policy();
        match self.persist_agents(Some(consent)) {
            Some(Ok(())) => self.emit(Event::Notice {
                message: text::AGENTS_SAVED.to_owned(),
            }),
            Some(Err(e)) => self.warn(text::agents_not_saved(&e)),
            None => {}
        }
    }

    /// [`crate::protocol::Op::AgentsAsk`]. Also an answer given in this turn does not count any
    /// more. Always tells how it went.
    pub(super) fn agents_ask(&mut self) {
        self.policy.ask_about_agents();
        self.host.agreed.clear();
        self.publish_policy();
        match self.persist_agents(None) {
            Some(Err(e)) => self.warn(text::agents_ask_not_saved(&e)),
            _ => self.emit(Event::Notice {
                message: text::AGENTS_ASK.to_owned(),
            }),
        }
    }

    /// `None`: this session saves nothing.
    fn persist_agents(&self, consent: Option<AgentConsent>) -> Option<Result<(), String>> {
        let save = self.config.persist_agents.as_ref()?;
        Some(save(consent))
    }
}
