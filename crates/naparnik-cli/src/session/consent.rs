//! "Always" in a question about an agent: loading, saving and withdrawing the consent, and what
//! `/status` and `/agents` say about it.

use std::path::PathBuf;
use std::sync::Arc;

use naparnik_core::config::{
    AgentConsent, Dirs, agent_consent, save_agent_consent, withdraw_agent_consent,
};
use naparnik_core::engine::{EngineHandle, PersistAgentsFn};
use naparnik_core::permissions::PermissionPolicy;
use tokio::sync::watch;

use crate::context::Context;
use crate::status::text;

/// Read at every start of a session, also of one `/resume` switches to.
pub(super) fn saved(ctx: &Context) -> Option<AgentConsent> {
    agent_consent(&ctx.dirs, &ctx.config.project_root).map(|(consent, _)| consent)
}

pub(super) fn persist(dirs: Dirs, root: PathBuf) -> PersistAgentsFn {
    Arc::new(move |consent| {
        match consent {
            Some(consent) => save_agent_consent(&dirs, &root, consent).map(|_| ()),
            None => withdraw_agent_consent(&dirs, &root),
        }
        .map_err(|e| e.to_string())
    })
}

/// The agents of the project work without questions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Free {
    pub consent: AgentConsent,
    /// Commands run in the sandbox: without it the consent for the sandbox does not count.
    pub sandboxed: bool,
    /// Holds the saved answer.
    pub file: Option<PathBuf>,
}

impl Free {
    /// The consent counts now.
    pub fn holds(&self) -> bool {
        self.sandboxed || self.consent == AgentConsent::WithoutSandbox
    }
}

/// Whether the agents work without questions now, and where that is saved.
#[derive(Clone)]
pub struct ConsentStatus {
    policy: watch::Receiver<PermissionPolicy>,
    dirs: Dirs,
    root: PathBuf,
    sandboxed: bool,
}

impl ConsentStatus {
    pub(super) fn new(handle: &EngineHandle, ctx: &Context, sandboxed: bool) -> Self {
        Self {
            policy: handle.policy.clone(),
            dirs: ctx.dirs.clone(),
            root: ctx.config.project_root.clone(),
            sandboxed,
        }
    }

    /// `None`: the agents ask.
    pub fn now(&self) -> Option<Free> {
        let consent = self.policy.borrow().agents()?;
        Some(Free {
            consent,
            sandboxed: self.sandboxed,
            file: agent_consent(&self.dirs, &self.root).map(|(_, path)| path),
        })
    }

    /// `/agents`.
    pub fn report(&self) -> &'static str {
        match self.now() {
            None => text::AGENTS_ARE_ASKING,
            Some(free) if free.holds() => text::AGENTS_ARE_FREE,
            Some(_) => text::AGENTS_NEED_SANDBOX,
        }
    }
}
