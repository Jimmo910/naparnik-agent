//! What the agents of an interactive session take over from it.

use std::path::PathBuf;
use std::sync::Arc;

use naparnik_api::Client;
use naparnik_core::config::{Dirs, SandboxSettings, expand_home};
use naparnik_core::onec::DetectionReport;
use naparnik_core::rules::Rules;
use naparnik_core::sandbox::{self, CommandSandbox, windows::leads_out};
use naparnik_core::tool::ToolRegistry;
use naparnik_core::workmate::Catalog;

use super::Agents;
use super::host::{AgentHost, SandboxFor};
use super::last_budget::LastBudget;
use super::store::Store;
use crate::context::Context;
use crate::session::{self, Setup};

/// `run_agent` and `apply_agent_patch` with what the agents take over from the session; not in
/// `exec`.
pub(crate) fn setup(
    ctx: &Context,
    options: Setup,
    (session_id, sandbox): (&str, &Arc<CommandSandbox>),
    registry: &mut ToolRegistry,
    backend: &Arc<Client>,
    onec: &DetectionReport,
    (workmate, rules): &(Arc<Catalog>, Arc<Rules>),
) -> anyhow::Result<Agents> {
    let agents = Agents::new();
    if !options.non_interactive {
        let settings = &ctx.config.settings;
        let host = AgentHost {
            backend: Arc::new(LastBudget::new(backend.clone())),
            conversation: session::conversation_params(ctx, onec),
            onec_roots: onec.detection.roots().to_vec(),
            rules: Arc::clone(rules),
            workmate: Arc::clone(workmate),
            reply_language: settings.reply_language.clone(),
            compact: settings.compact,
            budget: settings.budget,
            max_rounds: options.max_rounds,
            server_tools: settings.server_tools.clone(),
            checks: session::checks(ctx)?,
            checks_run: session::checks_run(ctx),
            hooks: crate::hooks::of_session(ctx, session_id),
            sandbox: sandbox_for(
                ctx.dirs.clone(),
                settings.sandbox.clone(),
                session::protected_files(ctx),
                Arc::clone(sandbox),
            ),
            store: Arc::new(Store::new(
                &ctx.dirs.data,
                session_id,
                &ctx.config.project_root,
                &ctx.dirs.original(&ctx.config.project_root),
                Arc::clone(sandbox),
            )),
        };
        agents.register(registry, host)?;
    }
    Ok(agents)
}

/// Makes the command sandbox of a code agent: the user's settings for its copy of the project,
/// the original closed ([`session::close_original`]). `session`: the sandbox of the session, which
/// knows the directories added to it when an agent starts.
pub(super) fn sandbox_for(
    dirs: Dirs,
    settings: SandboxSettings,
    protected: Vec<PathBuf>,
    session: Arc<CommandSandbox>,
) -> Box<SandboxFor> {
    Box::new(move |copy, original| {
        let mut settings = settings.clone();
        // A link out of the project leads out of it for an agent with its copy too.
        if cfg!(windows) && settings.windows {
            let home = sandbox::home_dir();
            settings.writable.retain(|path| {
                let path = expand_home(path, home.as_deref());
                path.is_some_and(|path| leads_out(original, &path).is_none())
            });
        }
        let mut policy = session::sandbox_policy(&dirs, &settings, &protected, copy);
        // Apply the project rules within the agent's own permissions.
        for dir in &session.policy().extra_roots {
            policy.restrict_added(dir);
        }
        session::close_original(&mut policy, original, &[]);
        // The session itself may work in a copy (`--worktree`).
        if let Some(first) = dirs.copied_from(original) {
            session::close_original(&mut policy, &first, &[]);
        }
        let mut sandbox = naparnik_tools::command::command_sandbox(settings.mode, policy);
        sandbox.marker_warning = Arc::clone(&session.marker_warning);
        Arc::new(sandbox)
    })
}
