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
mod last_budget;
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

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::protocol::Event;
use naparnik_core::session::journal_path;
use naparnik_core::tool::{RegistryError, ToolRegistry};
use tokio::sync::Semaphore;

use host::AgentHost;
pub(crate) use job::roles;
pub(crate) use setup::setup;
pub(crate) use store::{dir_of, sweep, sweep_session};
pub(crate) use text::PATCH_RUNNING;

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

/// Use the same SHA-256 as rewind, without keeping a backup. Check that the file still
/// contains the bytes we wrote or are about to pass to git.
fn patch_hash(path: &Path, bytes: &[u8]) -> std::io::Result<String> {
    use naparnik_core::rewind::{Backups, FileState};

    let state = Backups::with_limits(path, bytes.len() as u64, 0).state(path);
    if let FileState::File { sha256, .. } = state
        && std::fs::read(path)? == bytes
    {
        return Ok(sha256);
    }
    Err(std::io::ErrorKind::InvalidData.into())
}

/// The patches made in the project at `top` that are not applied yet: each session that can go on
/// (its journal is there) with its agents.
pub(crate) fn unapplied_from(data_dir: &Path, top: &Path) -> Vec<(String, Vec<String>)> {
    let Ok(top) = top.canonicalize() else {
        return Vec::new();
    };
    let mut sessions = store::names(&data_dir.join(store::DIR));
    sessions.retain(|id| journal_path(data_dir, id).is_some_and(|journal| journal.exists()));
    sessions.sort();
    let agents = |id: &String| -> Vec<String> {
        let records = store::unapplied(&dir_of(data_dir, id)).into_iter();
        let made_here = records.filter(|record| record.top == top);
        made_here.map(|record| record.agent).collect()
    };
    let found = sessions.into_iter().map(|id| (agents(&id), id));
    found
        .filter(|(agents, _)| !agents.is_empty())
        .map(|(agents, id)| (id, agents))
        .collect()
}

/// The agents of one session: the places they run in. A place is taken until its agent has
/// stopped and its conversation is deleted.
#[derive(Clone)]
pub(crate) struct Agents(Arc<Semaphore>, Arc<apply::Patches>);

impl Agents {
    fn new() -> Self {
        Self(
            Arc::new(Semaphore::new(MAX_AGENTS as usize)),
            Arc::default(),
        )
    }

    /// Adds `run_agent` and `apply_agent_patch` to the tools of an interactive session.
    fn register(&self, registry: &mut ToolRegistry, host: AgentHost) -> Result<(), RegistryError> {
        registry.register(Arc::new(apply::ApplyAgentPatch(
            Arc::clone(&host.store),
            Arc::clone(&self.1),
        )))?;
        registry.register(Arc::new(tool::RunAgent::new(host, Arc::clone(&self.0))))
    }

    /// Called at the start of shutdown. Only agent cleanup has a timeout: git must
    /// finish writing the project's files and report the result before runtime shutdown.
    pub(crate) async fn settled(&self, waiting: impl FnOnce(&Event)) -> Option<Event> {
        let (late, ()) = tokio::join!(self.1.settled(waiting), self.wait_agents());
        late
    }

    pub(crate) async fn wait_agents(&self) {
        let _ = tokio::time::timeout(SETTLE_TIMEOUT, self.0.acquire_many(MAX_AGENTS)).await;
    }
}
