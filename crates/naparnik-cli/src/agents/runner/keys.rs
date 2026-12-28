//! Which approval questions agents can share in one turn.

use std::path::PathBuf;

use naparnik_core::danger;
use naparnik_core::engine::QuestionKey;
use naparnik_core::protocol::{ApprovalKind, Risk};

/// The same files outside the project are the same question of every agent, wherever it works
/// and however it spells the paths.
pub(super) fn read(tool: &str, paths: &[PathBuf]) -> QuestionKey {
    QuestionKey {
        tool: tool.to_owned(),
        what: format!("{paths:?}"),
        cwd: PathBuf::new(),
        reason: None,
    }
}

/// Agents can share answers in the same directory. Dangerous commands and attachment
/// confirmations each need their own answer.
pub(super) fn command(
    tool: &str,
    kind: ApprovalKind,
    risk: Option<Risk>,
    reason: Option<&str>,
    command: &str,
    cwd: PathBuf,
) -> Option<QuestionKey> {
    let ordinary = kind == ApprovalKind::Tool
        && risk == Some(Risk::Execute)
        && !naparnik_tools::RunCommand::needs_attachment_approval(command)
        && danger::classify(command).is_none();
    ordinary.then(|| QuestionKey {
        tool: tool.to_owned(),
        what: command.to_owned(),
        cwd,
        reason: reason.map(str::to_owned),
    })
}
