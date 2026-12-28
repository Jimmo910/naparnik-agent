//! Texts of the Windows sandbox for the model (English).

use super::Problem;

/// Who lets a command out of the sandbox. `asks`: an unsandboxed call is put to the user.
fn who(asks: bool) -> &'static str {
    if asks {
        "the user decides whether to run it without the sandbox"
    } else {
        "confirmations are off, so it runs without the sandbox at once unless it matches an ask \
         rule of the user or requires separate approval for Naparnik attachments"
    }
}

/// The preamble's sandbox section on Windows.
pub(crate) fn preamble(asks: bool) -> String {
    format!(
        "Command sandbox: run_command and the checks after edits may write only inside the project \
         directory, their own temp directory (TEMP) and the directories the user made writable. \
         Read-only there when they exist: project settings, .naparnik/ and in every .git the files \
         config, config.worktree, commondir and info/attributes and the directories hooks/, \
         modules/, worktrees/, rebase-merge/, rebase-apply/ and sequencer/; a .git and the \
         directories above it cannot be renamed or removed. Do not create the missing ones \
         yourself: a new commondir, or a new config.worktree that runs programs, is renamed after \
         the command, the others are not undone. Writing to the registry and to the user's profile \
         is denied, except where every user of the computer may write. sh, bash and other MSYS2 \
         programs of Git for Windows do not start there, nor do git hooks and ! aliases. HTTPS of \
         curl.exe and Invoke-WebRequest (Schannel) fails there. An .exe inside the project may write only \
         there even when it is started outside the sandbox (low integrity label). NOT \
         restricted: the network, network drives (do not write there), reading files (do not read \
         or send credentials), other programs of the user (do not end them or send keys to their \
         windows). If a command really \
         needs to write elsewhere (git config, installing packages for the user), call run_command \
         with unsandboxed: true and a short reason: {}. Do not work around the restrictions in \
         other ways.",
        who(asks)
    )
}

/// The hint after a failed command whose `output` looks like a denial.
pub(crate) fn denial_hint(output: &str, asks: bool) -> String {
    if super::shell_refused(output) {
        return format!(
            "[sandbox] sh, bash and other MSYS2 programs of Git for Windows cannot start in the \
             Windows sandbox, so git hooks and ! aliases do not run there. Use PowerShell or cmd \
             instead; do not skip a git hook. If the command needs them, call run_command again \
             with unsandboxed: true and a short reason: {}.",
            who(asks)
        );
    }
    format!(
        "[sandbox] The command could write only inside the project (not in .git/config, .git/hooks \
         and project settings), its own TEMP and the directories the user made writable. If it \
         really needs more, call run_command again with unsandboxed: true and a short reason: {}.",
        who(asks)
    )
}

pub(super) fn problem(problem: &Problem) -> String {
    let what = match problem {
        Problem::Drive(root) => format!("the write root {} is a whole drive", root.display()),
        Problem::Network(root) => format!("{} is on a network drive", root.display()),
        Problem::NoAccessLists(root) => format!(
            "{} is on a volume without access lists (FAT, exFAT)",
            root.display()
        ),
        Problem::Contains { root, path } => format!(
            "the write root {} contains {}, which commands must not write",
            root.display(),
            path.display()
        ),
        Problem::Link(path) => format!(
            "{} is a link, and what it leads to cannot be protected",
            path.display()
        ),
        Problem::Moved(path) => format!(
            "{} leads elsewhere than at the start of the session",
            path.display()
        ),
        Problem::AccessList { path, .. } => format!(
            "the access list of {} cannot be read or changed",
            path.display()
        ),
        Problem::Label { path, .. } => format!(
            "the integrity label of {}, without which commands do not run, cannot be set",
            path.display()
        ),
        Problem::Waited(path) => format!(
            "another running naparnik is still setting the access rights of {}; it can be tried again \
             later",
            path.display()
        ),
        Problem::TooManyClosed { path, limit } => format!(
            "{} holds more than {limit} files and directories, too many to check that commands \
             cannot write them",
            path.display()
        ),
        Problem::Temp(_) => "the temp directory for commands cannot be made".to_owned(),
        Problem::Protect(_) => "the program could not protect its own memory".to_owned(),
        Problem::Program => "the program's own file was not found".to_owned(),
    };
    format!("{what}. No sandboxed command runs here; tell the user, who sees the details")
}
