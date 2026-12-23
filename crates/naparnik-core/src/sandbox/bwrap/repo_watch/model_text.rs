//! Texts of the repository watch for the model (English; the screen's are in `text.rs`).

use std::path::PathBuf;

use super::RepoEvent;

/// Findings shown at most; the rest are counted.
const SHOWN: usize = 5;

fn findings(findings: &[String]) -> String {
    let mut out = findings
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    if findings.len() > SHOWN {
        out.push_str(&format!("; and {} more", findings.len() - SHOWN));
    }
    out
}

fn renames(renamed: &[(PathBuf, PathBuf)]) -> String {
    renamed
        .iter()
        .map(|(old, new)| format!("{} -> {}", old.display(), new.display()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What not to do, and what to do instead.
const ADVICE: &str = "Do not create or change git repositories whose config, hooks or commondir \
                      run programs from the sandbox; if the user needs one, ask them to run that \
                      command with unsandboxed: true.";

/// The line appended to the tool result for one event.
pub(super) fn event(event: &RepoEvent) -> String {
    match event {
        RepoEvent::Blocked {
            location,
            findings: found,
            renamed,
        } => format!(
            "WARNING: this command made {} a git repository whose settings run programs ({}). \
             So that no git outside the sandbox runs them, the program renamed: {}; the user \
             was told. {ADVICE}",
            location.display(),
            findings(found),
            renames(renamed)
        ),
        RepoEvent::MovedBlocked {
            location,
            findings: found,
            renamed,
        } => format!(
            "WARNING: this command moved the user's git repository to {} and gave it new settings \
             that run programs. It has now: {}. So that no git outside the sandbox runs them, the \
             program renamed: {}; the user was told how to get it back. {ADVICE}",
            location.display(),
            findings(found),
            renames(renamed)
        ),
        RepoEvent::BlockFailed {
            location,
            findings: found,
            renamed,
            error,
        } => {
            let done = if renamed.is_empty() {
                String::new()
            } else {
                format!(" Already renamed: {}.", renames(renamed))
            };
            format!(
                "WARNING: this command made {} a git repository whose settings run programs ({}); \
                 it could not be made harmless ({error}), perhaps because another command was \
                 changing the directory.{done} The user was told not to run git there. {ADVICE}",
                location.display(),
                findings(found)
            )
        }
        RepoEvent::Undone { location, renamed } => format!(
            "WARNING: this command added files to the git repository {} that move its config and \
             hooks elsewhere or hold settings that run programs. So that no git outside the sandbox \
             reads them, the program renamed: {}; the user was told. {ADVICE}",
            location.display(),
            renames(renamed)
        ),
        RepoEvent::Changed {
            location,
            findings: found,
        } => format!(
            "WARNING: this command changed the git repository {}: new settings that run \
             programs ({}). The user was told not to run git there until they have checked \
             them. {ADVICE}",
            location.display(),
            findings(found)
        ),
        RepoEvent::Doubtful {
            location,
            findings: found,
        } => format!(
            "WARNING: while a background command or a sandboxed MCP server was running, the git \
             repository {} appeared or changed, and its settings run programs ({}). A command, the \
             server or the user did it; nothing was renamed, the user was told to check it \
             before running git there. {ADVICE}",
            location.display(),
            findings(found)
        ),
        RepoEvent::Incomplete { limit } => format!(
            "WARNING: this command may have planted a git repository whose settings run \
             programs, and it was not checked (more than {limit} entries in the project and the \
             writable directories): nothing was checked or renamed. The user was told not to \
             run git where the command wrote until they have checked. {ADVICE}"
        ),
    }
}
