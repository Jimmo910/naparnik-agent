//! Agents the main model starts with the `run_agent` tool: a second [`Engine`] on the same
//! backend with its own conversation, its own tools and a copy of the session's live permission
//! policy. [`tool`] is the tool, [`runner`] owns a running agent, [`role`] says what an agent of
//! a role may use, [`job`] narrows that for an agent from a file, [`references`] checks the `path:line` references of its answer. A code agent
//! works in a [`workspace`]; its patch waits in the [`store`] for `apply_agent_patch` ([`apply`]).
//!
//! [`Engine`]: naparnik_core::engine::Engine

mod apply;
mod host;
mod job;
mod model_text;
mod references;
mod role;
mod runner;
mod setup;
mod store;
#[cfg(test)]
mod tests;
mod text;
mod tool;
mod work;
mod workspace;

use std::sync::Arc;
use std::time::Duration;

use naparnik_core::tool::{RegistryError, ToolRegistry};
use tokio::sync::Semaphore;

use host::AgentHost;
pub(crate) use job::roles;
pub(crate) use setup::setup;
pub(crate) use store::{dir_of, sweep, sweep_session, unapplied_from};

/// Agents running at once in a session; the others wait for a free place.
const MAX_AGENTS: u32 = 3;
/// How long the end of a session waits for its stopped agents ([`Agents::settled`]).
const SETTLE_TIMEOUT: Duration = Duration::from_secs(10);

/// Files named in one line of a report.
const LISTED_FILES: usize = 50;

/// `a, b, +3`: the first [`LISTED_FILES`] names and how many are left out.
fn list(names: &[String]) -> String {
    let shown = names.len().min(LISTED_FILES);
    let mut line = names[..shown].join(", ");
    if shown < names.len() {
        line.push_str(&format!(", +{}", names.len() - shown));
    }
    line
}

/// The agents of one session: the places they run in. A place is taken until its agent has
/// stopped and its conversation is deleted.
pub(crate) struct Agents(Arc<Semaphore>);

impl Agents {
    fn new() -> Self {
        Self(Arc::new(Semaphore::new(MAX_AGENTS as usize)))
    }

    /// Adds `run_agent` and `apply_agent_patch` to the tools of an interactive session.
    fn register(&self, registry: &mut ToolRegistry, host: AgentHost) -> Result<(), RegistryError> {
        registry.register(Arc::new(apply::ApplyAgentPatch(Arc::clone(&host.store))))?;
        registry.register(Arc::new(tool::RunAgent::new(host, Arc::clone(&self.0))))
    }

    /// Waits until every agent has cleaned up, at most [`SETTLE_TIMEOUT`]. Call it after the
    /// engine was told to stop: that is what stops the agents.
    pub(crate) async fn settled(&self) {
        let _ = tokio::time::timeout(SETTLE_TIMEOUT, self.0.acquire_many(MAX_AGENTS)).await;
    }
}
