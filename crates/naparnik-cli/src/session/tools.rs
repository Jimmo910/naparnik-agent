//! The tools of a session that are the program's own.

use naparnik_core::background::Background;
use naparnik_core::loops::LoopPace;
use naparnik_core::tool::ToolRegistry;
use naparnik_tools::dialog::PresentPlan;

use super::{Source, checks};
use crate::context::Context;

/// The built-in tools with the checks after edits; commands in the background not in `exec`, whose
/// process ends with its only turn: there `background` only keeps the long outputs.
pub(super) fn builtin_tools(
    ctx: &Context,
    non_interactive: bool,
    background: &Background,
) -> anyhow::Result<ToolRegistry> {
    let mut registry = ToolRegistry::new();
    let checks = Some(checks(ctx)?);
    if non_interactive {
        naparnik_tools::register_all_with_checks(&mut registry, checks, background)?;
    } else {
        naparnik_tools::register_session_tools(&mut registry, checks, background)?;
    }
    Ok(registry)
}

/// The background commands of the session: none yet, their ids after those of a resumed one.
pub(super) fn background_of(source: &Source) -> Background {
    match source {
        Source::New { .. } => Background::default(),
        Source::Resume(locked) => Background::resuming(&locked.journal.records),
    }
}

/// The `/loop` pacing tools and their handle: registered after the names were taken (they are
/// offered only while a self-paced loop exists, so the preamble and `/tools` leave them out);
/// not in `exec`.
pub(super) fn loop_tools(
    registry: &mut ToolRegistry,
    non_interactive: bool,
) -> anyhow::Result<LoopPace> {
    let pace = LoopPace::new();
    if !non_interactive {
        naparnik_tools::register_loop_tools(registry, &pace)?;
    }
    Ok(pace)
}

/// The model's questions to the user, not in `exec`. Returns the names of the tools so far without
/// `present_plan`: it is offered in the `plan` mode only, whose text in the preamble names it.
pub(super) fn dialog_tools(
    registry: &mut ToolRegistry,
    non_interactive: bool,
) -> anyhow::Result<Vec<String>> {
    if !non_interactive {
        naparnik_tools::register_dialog_tools(registry)?;
    }
    let mut names = registry.names();
    names.retain(|name| name != PresentPlan::NAME);
    Ok(names)
}
