//! Built-in tools of the agent: files, search, commands, plan, questions to the user, 1C, `/loop` pacing (`docs/ARCHITECTURE.md` §3.3).

pub mod checks;
pub mod command;
pub mod dialog;
pub mod fs;
pub mod git_dirs;
pub mod git_include;
pub mod git_place;
pub mod git_program;
pub mod git_settings;
pub mod hooks;
pub mod loops;
mod model_text;
pub mod onec;
pub mod plan;
mod text;
pub mod worktree;

use std::sync::Arc;

use naparnik_core::background::Background;
use naparnik_core::tool::{RegistryError, ToolRegistry};

pub use checks::{Checked, Checks, ChecksError};
pub use command::{CommandOutput, CommandStop, RunCommand, SessionCommand};
pub use dialog::register_dialog_tools;
pub use fs::{register_file_tools, register_file_tools_with_checks};
pub use hooks::{HookState, HookTrust, Hooks};
pub use loops::{GoalCheck, LoopNext, LoopStop, register_loop_tools};
pub use onec::register_onec_tools;
pub use plan::UpdatePlan;

/// Registers `run_command` without background commands, `update_plan` and `command_output`, which
/// reads the outputs too long for one result: they stay in `outputs`.
pub fn register_command_tools(
    registry: &mut ToolRegistry,
    outputs: &Background,
) -> Result<(), RegistryError> {
    registry.register(Arc::new(SessionCommand::foreground_only(outputs.clone())))?;
    registry.register(Arc::new(UpdatePlan))?;
    registry.register(Arc::new(CommandOutput::new(outputs.clone())))
}

/// Registers every built-in tool of a run without a user: the file tools, then those of
/// [`register_command_tools`].
pub fn register_all(registry: &mut ToolRegistry) -> Result<(), RegistryError> {
    register_all_with_checks(registry, None, &Background::default())
}

/// [`register_all`] with the checks after edits of the session (see [`checks`]) and its `outputs`.
pub fn register_all_with_checks(
    registry: &mut ToolRegistry,
    checks: Option<Arc<Checks>>,
    outputs: &Background,
) -> Result<(), RegistryError> {
    register_file_tools_with_checks(registry, checks)?;
    register_command_tools(registry, outputs)
}

/// [`register_all_with_checks`] for an interactive session: its `run_command` can leave a command
/// running in `background`, `command_output` reads its output too, and `command_stop` stops it.
pub fn register_session_tools(
    registry: &mut ToolRegistry,
    checks: Option<Arc<Checks>>,
    background: &Background,
) -> Result<(), RegistryError> {
    register_file_tools_with_checks(registry, checks)?;
    registry.register(Arc::new(SessionCommand::new(background.clone())))?;
    registry.register(Arc::new(UpdatePlan))?;
    registry.register(Arc::new(CommandOutput::new(background.clone())))?;
    registry.register(Arc::new(CommandStop::new(background.clone())))
}
