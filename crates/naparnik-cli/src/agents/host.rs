//! What every agent gets from the session that starts it.

use std::path::Path;
use std::sync::Arc;

use naparnik_api::ConversationParams;
use naparnik_core::backend::Backend;
use naparnik_core::config::{BudgetSettings, CompactSettings, ReplyLanguage, ServerToolsSettings};
use naparnik_core::onec::OnecRoot;
use naparnik_core::rules::Rules;
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::workmate::Catalog;
use naparnik_tools::{Checks, Hooks};

use super::store::Store;

/// Makes the command sandbox of an agent for `(copy, original repository)`.
pub(super) type SandboxFor = dyn Fn(&Path, &Path) -> Arc<CommandSandbox> + Send + Sync;

/// What the agents take over from the session.
pub(super) struct AgentHost {
    pub(super) backend: Arc<dyn Backend>,
    pub(super) conversation: ConversationParams,
    pub(super) onec_roots: Vec<OnecRoot>,
    /// The rules of the session; every agent gets them anew.
    pub(super) rules: Arc<Rules>,
    /// The agents from files.
    pub(super) workmate: Arc<Catalog>,
    pub(super) reply_language: ReplyLanguage,
    pub(super) compact: CompactSettings,
    pub(super) budget: BudgetSettings,
    /// `--max-rounds` of the session; `None`: the engine's default.
    pub(super) max_rounds: Option<u32>,
    pub(super) server_tools: ServerToolsSettings,
    /// The checks after edits, and whether any of them will run.
    pub(super) checks: Arc<Checks>,
    pub(super) checks_run: bool,
    pub(super) hooks: Arc<Hooks>,
    pub(super) sandbox: Box<SandboxFor>,
    pub(super) store: Arc<Store>,
}
