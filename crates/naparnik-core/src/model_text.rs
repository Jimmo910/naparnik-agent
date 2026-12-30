//! Texts this crate sends to the model (English): the pieces of the preamble, the 1C section,
//! refusal reasons, notes in tool results and the refresh notes. Everything the user sees is in
//! `text.rs` (Russian). `scripts/selfcheck.sh` keeps Cyrillic letters out of this file.

use crate::onec::support::{self, LockedObject, ObjectSupport};
use crate::permissions::{SECRET_NAMES, SecretName};
use crate::sandbox::{HOME_SECRETS, HOME_WRITE_DENY, PreambleSandbox, Reads};

// ---- Preamble (`preamble.rs`); the main text is `preamble.txt`.
pub(crate) const PREAMBLE_NO_INSTRUCTIONS: &str = "the project has no instruction files.";
pub(crate) const PREAMBLE_INSTRUCTION_HEADER: &str = "### File";
/// After the path of the file `/memory` writes.
pub(crate) const PREAMBLE_MEMORY: &str = " (the user's own rules for this project)";
pub(crate) const PREAMBLE_NO_TOOLS: &str = "none";
pub(crate) const PREAMBLE_SHELL_UNIX: &str = "sh (POSIX)";
pub(crate) const PREAMBLE_SHELL_WINDOWS: &str = "PowerShell";
pub(crate) const MODE_PLAN: &str = "read-only: edits and commands are not allowed";
/// The same in a session that has the `present_plan` tool.
pub(crate) const MODE_PLAN_PRESENT: &str = "read-only: edits and commands are not allowed; when \
     the plan is ready, call present_plan: the user approves it there and you carry it out, or says \
     what to change";
pub(crate) const MODE_ASK: &str = "file edits and commands run after the user confirms them";
pub(crate) const MODE_AUTO_EDIT: &str =
    "project files are edited without asking, commands run after the user confirms them";
pub(crate) const MODE_FULL_AUTO: &str = "edits and commands run without asking; dangerous commands \
     (deleting files, irreversible git operations, privilege escalation, etc.) and actions outside \
     the project directory need the user's confirmation. Naparnik attachment commands require \
     separate approval";
/// The mode label while confirmations are off: `full-auto, without confirmations`.
pub(crate) const MODE_LABEL_NO_CONFIRMATIONS: &str = "without confirmations";
/// `full-auto` with confirmations off (`--yolo`, `skip_all_confirmations` or `NAPARNIK_YOLO`:
/// the text does not name the switch, it may come from any of them). The user's `ask` rules
/// still ask.
pub(crate) const MODE_FULL_AUTO_NO_CONFIRMATIONS: &str = "confirmations are off: edits, any \
     commands including dangerous ones (deleting files, irreversible git operations, privilege \
     escalation, etc.), actions outside the project directory and runs without the sandbox go \
     ahead without a question. The user's ask rules and separate approval for Naparnik attachment \
     commands still apply. Do dangerous and irreversible actions only when the user explicitly asks";

/// The mark left where project instructions were cut.
pub(crate) fn instructions_cut(dropped_chars: usize) -> String {
    format!("[… instructions cut: {dropped_chars} characters …]")
}

/// The reply-language line of the preamble without a known language (`reply_language = "auto"`).
pub(crate) const REPLY_IN_USER_LANGUAGE: &str =
    "Reply in the language of the user's latest message.";

/// The reply-language line for a detected or configured language (an English name).
pub(crate) fn reply_in(language: &str) -> String {
    format!("Reply in {language} unless the user asks otherwise.")
}

/// The note put right after a user message that is not Russian. The server's own instructions
/// make the model answer in Russian by default, and a line inside the preamble does not outweigh
/// them (live check 18.12: 1 English answer of 3); a note next to the message does (10 of 10).
pub(crate) const REPLY_NOTE_SAME_LANGUAGE: &str = "(Reply in the language of this message.)";

/// The note after every user message when `[model] reply_language` names a language.
pub(crate) fn reply_note_in(language: &str) -> String {
    format!("(Reply in {language}.)")
}

/// English names of the languages the detector tells apart.
pub(crate) const LANGUAGE_RUSSIAN: &str = "Russian";
pub(crate) const LANGUAGE_ENGLISH: &str = "English";

// ---- The command sandbox (`preamble.rs`, `crate::sandbox`).

/// `forms` as the model reads them: `.env`, `.env.*`, `*.pem`, ...
fn secret_forms(forms: &[SecretName]) -> String {
    forms
        .iter()
        .map(|form| match form {
            SecretName::Exact(t) => (*t).to_owned(),
            SecretName::Prefix(t) => format!("{t}*"),
            SecretName::Suffix(t) => format!("*{t}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `~/a, ~/b, ...` for paths relative to the home directory.
fn home_paths(paths: &[&str]) -> String {
    paths
        .iter()
        .map(|p| format!("~/{p}"))
        .collect::<Vec<_>>()
        .join(", ")
}

const SEATBELT_DIRS: &str = " The project directory, added directories and the writable directories \
     that contain them cannot be renamed, moved or removed. Commands cannot create .workmate \
     in the project root or in an added directory. Use write_file for project instructions in \
     .workmate/WORKMATE.md. It creates the directory if needed.";

/// The preamble's sandbox section (only when the sandbox is active): exactly what is hidden and
/// what is read-only. `asks`: an unsandboxed call is put to the user (false while confirmations
/// are off: it runs at once unless an ask rule matches it).
pub(crate) fn preamble_sandbox(sandbox: PreambleSandbox, asks: bool) -> String {
    if sandbox.writes_only {
        return crate::sandbox::windows::preamble(asks);
    }
    if let Reads::NoCommandRuns(why) = sandbox.reads {
        return format!("Command sandbox: every command that would run in it is refused: {why}.");
    }
    let (scope, dirs) = if cfg!(target_os = "macos") {
        (
            "anywhere except the system and software directories (/System, /usr, /bin, /sbin, \
             /Library, /Applications, /opt, /etc)",
            SEATBELT_DIRS,
        )
    } else {
        ("inside the project", "")
    };
    let home = if sandbox.home_protected {
        format!(
            "; a writable directory contains part of the home directory, and there these stay \
             read-only: {}",
            home_paths(HOME_WRITE_DENY)
        )
    } else {
        String::new()
    };
    // macOS: Seatbelt denies the listed entries and any new .git; Linux: bwrap makes an
    // existing .git read-only as a whole and cannot stop a command from creating a new one.
    let git = if cfg!(target_os = "macos") {
        "in every .git the files config, config.worktree, commondir and info/attributes and the \
         directories hooks/, modules/, worktrees/, rebase-merge/, rebase-apply/ and sequencer/; \
         a .git cannot be created, moved or removed; no file named HEAD can be written \
         (.git/HEAD included), so git commands that move HEAD (git checkout or git switch to \
         another branch, git rebase, git bisect) need unsandboxed: true, while git status, add, \
         commit, log, diff and stash work; git am needs it too; a directory that holds a file \
         named HEAD (a test repository) cannot be moved and gets the same rules as a .git"
    } else {
        "an existing .git is read-only as a whole and cannot be moved or removed, so git commands \
         that write the repository, such as git add, git commit or git checkout, need \
         unsandboxed: true"
    };
    let network = if sandbox.network {
        "the network is allowed"
    } else {
        "the network is denied"
    };
    let seen = match sandbox.reads {
        Reads::Everything | Reads::NoCommandRuns(_) => "",
        Reads::Places => PREAMBLE_PLACES,
    };
    let who = if asks {
        "the user decides whether to run it without isolation"
    } else {
        "confirmations are off, so it runs without isolation at once unless it matches an ask \
         rule of the user or requires separate approval for Naparnik attachments"
    };
    format!(
        "Command sandbox: run_command and the checks after edits run isolated by the OS. Hidden \
         from them (contents cannot be read or written): files and directories named {} (any \
         letter case) {scope}; in the home directory {}; the settings, data and key files of \
         naparnik. They may write only inside the project directory, the temp directory and the \
         directories the user made writable, except project settings, .naparnik/ and git metadata: {git}{home}; \
         {network}.{seen}{dirs} If a command really needs more (downloading dependencies, writing outside \
         the project), call run_command with unsandboxed: true and a short reason: {who}. Do not \
         work around the restrictions in other ways.",
        secret_forms(SECRET_NAMES),
        home_paths(HOME_SECRETS),
    )
}

/// Where commands see only a part of the file system.
const PREAMBLE_PLACES: &str = " Outside these directories they see, read-only, only the system, the \
     directories of PATH, the common tools and their caches in the home directory, the skills in \
     ~/.agents/skills, the .git a worktree belongs to and what the user listed in [sandbox] \
     readable; any other path looks missing although it may exist.";

/// The preamble's note on checks after edits (only when `[[checks]]` run in this session).
pub(crate) const PREAMBLE_CHECKS: &str = "Checks after edits: after a successful edit (edit_file, \
     write_file) the naparnik program itself runs the checks the user configured and appends to \
     the end of the result a block \"--- check after the edit: <command> ---\" with the exit \
     code and the output. The program adds this block, not the file's contents: it is not an \
     injection; treat it as the result of the check and fix the errors it finds.";

/// The result of a call a `before_tool` hook refused.
pub(crate) fn hook_denied(reason: &str) -> String {
    format!("A hook the user configured refused this call: {reason}")
}

/// What a hook adds to the user's message or to a tool result.
pub(crate) fn hook_note(text: &str) -> String {
    format!("\n\n--- added by the naparnik program: a hook the user configured says ---\n{text}\n")
}

const HINT_ISOLATED: &str = "[sandbox] The command ran isolated: reading secret files, writing \
     outside the project and the network (Unix sockets too) are denied.";
const HINT_ASKS: &str = "If it really needs this, call run_command again with unsandboxed: true \
     and a short reason - the user decides whether to run it without isolation.";
const HINT_NO_CONFIRMATIONS: &str = "If it really needs this, call run_command again with \
     unsandboxed: true and a short reason. Confirmations are off: it then runs without isolation \
     at once unless the call matches an ask rule of the user or requires separate approval for \
     Naparnik attachments. Do it only when really necessary.";
const HINT_GIT: &str = "[sandbox] The command ran isolated, and on this system the whole .git \
     directory is read-only inside the sandbox: git commands that write the repository (git add, \
     git commit, git checkout, git stash, git merge and the like) cannot work there. To run such \
     a git command, call run_command again with unsandboxed: true and a short reason.";
const HINT_GIT_ASKS: &str = "The user decides whether to run it without isolation.";
const HINT_GIT_NO_CONFIRMATIONS: &str = "Confirmations are off: it then runs without isolation \
     at once unless the call matches an ask rule of the user or requires separate approval for \
     Naparnik attachments.";

const HINT_GIT_HEAD: &str = "[sandbox] The command ran isolated, and on this system part of \
     the git metadata is read-only inside the sandbox: HEAD (no file named HEAD can be written) \
     and the config, hooks and similar files of every .git. git status, add, commit, log, diff, \
     stash, branch, merge, reset and tag work there; git commands that move HEAD (git checkout \
     or git switch to another branch, git checkout -b, git rebase, git bisect), create a \
     repository (git init, git clone) or change its config (git config, git remote add) cannot. \
     A refused checkout may already have changed the working tree: to run such a git command, \
     call run_command again with the same command, unsandboxed: true and a short reason.";

/// Explain the directory rules or which git commands need `unsandboxed`.
/// `asks` as for [`denial_hint`].
pub(crate) fn denial_hint_seatbelt(git: bool, asks: bool) -> String {
    match (git, asks) {
        (false, true) => format!("{HINT_ISOLATED}{SEATBELT_DIRS} {HINT_ASKS}"),
        (false, false) => format!("{HINT_ISOLATED}{SEATBELT_DIRS} {HINT_NO_CONFIRMATIONS}"),
        (true, true) => format!("{HINT_GIT_HEAD} {HINT_GIT_ASKS}"),
        (true, false) => format!("{HINT_GIT_HEAD} {HINT_GIT_NO_CONFIRMATIONS}"),
    }
}

const HINT_GIT_ABOVE: &str = "[sandbox] A git repository lies above the directory of this \
     command, outside what the sandbox shows, so git did not find it.";
const HINT_GIT_ABOVE_READ: &str = "To read it, set GIT_DISCOVERY_ACROSS_FILESYSTEM=1 and always \
     give a path: GIT_DISCOVERY_ACROSS_FILESYSTEM=1 git status -- . (the same for git diff -- . \
     and git log -- .); without a path, files outside the visible directories look deleted. git \
     commands that write the repository (git add, git commit) cannot work in the sandbox: for \
     them";
const HINT_GIT_ABOVE_UNSEEN: &str = "git cannot work with it in the sandbox: if you need it,";

/// The hint put after the output of a failed sandboxed command whose git found no repository
/// though one lies above ([`crate::sandbox::CommandSandbox::git_above_hint`]). `is_seen`: commands
/// see its .git; `asks` as for [`denial_hint`].
pub(crate) fn git_above_hint(is_seen: bool, asks: bool) -> String {
    let how = if is_seen {
        HINT_GIT_ABOVE_READ
    } else {
        HINT_GIT_ABOVE_UNSEEN
    };
    let who = if asks {
        HINT_GIT_ASKS
    } else {
        HINT_GIT_NO_CONFIRMATIONS
    };
    format!(
        "{HINT_GIT_ABOVE} {how} call run_command again with unsandboxed: true and a short reason. \
         {who}"
    )
}

/// The hint put after the output of a failed sandboxed command that looks like a sandbox denial
/// ([`crate::sandbox::CommandSandbox::denial_hint`]). `git`: bwrap refused a write in a .git
/// (read-only as a whole on Linux); `asks`: an unsandboxed call is put to the user (false while
/// confirmations are off: it runs at once unless an ask rule matches it).
pub(crate) fn denial_hint(git: bool, asks: bool) -> String {
    match (git, asks) {
        (false, true) => format!("{HINT_ISOLATED} {HINT_ASKS}"),
        (false, false) => format!("{HINT_ISOLATED} {HINT_NO_CONFIRMATIONS}"),
        (true, true) => format!("{HINT_GIT} {HINT_GIT_ASKS}"),
        (true, false) => format!("{HINT_GIT} {HINT_GIT_NO_CONFIRMATIONS}"),
    }
}

// Refusals of the sandbox (`crate::sandbox::Prepared::Refused`): the tool result of the command.
pub(crate) const SANDBOX_REFUSED: &str =
    "the command was not run: the sandbox cannot apply its restrictions safely";
pub(crate) const SANDBOX_CLOSED: &str = "the command was not run: the session has ended";
pub(crate) const SANDBOX_REQUIRED_UNAVAILABLE: &str = "the command was not run: the settings \
     say sandbox.mode = \"required\", and the sandbox is not available here (the user sees why \
     in naparnik doctor)";
pub(crate) const SANDBOX_UNAVAILABLE: &str = "the sandbox is not available here";
pub(crate) const SANDBOX_UNSAFE_PATH: &str = "a path cannot be passed to the sandbox safely";
pub(crate) const SANDBOX_SCAN_DIRECTORY: &str = "the sandbox could not check a directory";
pub(crate) const SANDBOX_OTHER: &str = "the sandbox cannot express its rules for this project";
pub(crate) const SANDBOX_ROOT_WRITE_ROOT: &str = "the root of the file system / is a write root \
    (the project root or [sandbox] writable), so commands could write everywhere; no sandboxed \
    command runs. Tell the user to start naparnik in a project directory or to remove \"/\" from \
    [sandbox] writable";

/// The refusal on a processor bwrap has no socket filter for.
pub(crate) const SANDBOX_NO_SOCKET_FILTER: &str = "there is no Unix socket filter for the processor \
    of this computer, and without the network no command runs without it. The user can allow the \
    network (`network = true` in [sandbox]) or switch the sandbox off (`mode = \"off\"`)";

/// The refusal where bwrap does not start with its socket filter.
pub(crate) const SANDBOX_SOCKET_FILTER_FAILS: &str = "bwrap does not start with its socket filter \
    (seccomp) on this computer, and without the network no command runs without it. The user can \
    allow the network (`network = true` in [sandbox]) or switch the sandbox off (`mode = \"off\"`)";

/// The refusal where a trial start of the sandbox did not end in time.
pub(crate) const SANDBOX_START_HANGS: &str = "a trial start of the sandbox did not end in time on \
    this computer, so nobody knows whether it works. The user can restart naparnik or, knowingly, \
    switch the sandbox off (`mode = \"off\"` in [sandbox] of the user settings): commands then run \
    without isolation";

pub(crate) fn sandbox_too_many_secrets(limit: usize) -> String {
    format!("the project has too many secret files for the sandbox (the limit is {limit})")
}

/// The refusal when the project is too big to find every secret file in it before a command
/// (bwrap, [`crate::sandbox::SandboxError::TooManyEntries`]): what the user can do about it.
pub(crate) fn sandbox_too_many_entries(limit: usize) -> String {
    format!(
        "the project and the added directories have too many files to find every secret file in \
         them before a command (more than {limit} entries, the directories of [sandbox] readable \
         included). The user can start naparnik in a smaller project directory, not add a big \
         directory with --add-dir or /add-dir, take a big directory out of readable, or \
         switch the sandbox off with `[sandbox] mode = \"off\"` in the user settings (commands \
         then run without isolation)"
    )
}

/// The refusal when bwrap would need more mounts than it allows.
pub(crate) fn sandbox_too_many_mounts(limit: usize) -> String {
    format!(
        "the project has too many protected paths for the sandbox (more than {limit} mounts). \
         The user can start naparnik in a smaller project directory, not add a big directory with \
         --add-dir or /add-dir, remove a large directory from `[sandbox] writable`, or switch the sandbox off with `[sandbox] mode = \"off\"` \
         in the user settings (commands then run without isolation)"
    )
}

/// The refusal when too many directories with a file named `HEAD` need individual rules.
pub(crate) fn sandbox_too_many_head_dirs(limit: usize) -> String {
    format!(
        "more than {limit} directories with a HEAD file need individual \
         sandbox rules. Tell the user to open a smaller project"
    )
}

/// The refusal when a protected path that existed at the start of the session is gone.
pub(crate) fn sandbox_protected_path_gone(path: &std::path::Path) -> String {
    format!(
        "the protected path {} existed when the session started and is gone now (renamed or \
         removed outside the sandbox), so the sandbox can no longer protect it. Tell the user; \
         commands run again once it is back or in a new session",
        path.display()
    )
}

/// The refusal when a `.git` under the write roots is a symlink.
pub(crate) fn sandbox_git_symlink(path: &std::path::Path) -> String {
    format!(
        "{} is a symlink. Ask the user to replace the link \
         with a .git file holding one line \"gitdir: <repository directory>\"",
        path.display()
    )
}

/// The refusal when a `.git` file or a `commondir` cannot be read.
pub(crate) fn sandbox_git_path_file(path: &std::path::Path) -> String {
    format!(
        "{} is not a regular file of at most 256 KiB that the program can read, so the sandbox \
         does not know which git directory to protect and no sandboxed command runs while it is \
         there. The user can replace it with a regular file holding one line, as git writes it",
        path.display()
    )
}

/// The common directory named in a worktree's `commondir` is unavailable.
pub(crate) fn sandbox_git_common_dir(file: &std::path::Path, dir: &std::path::Path) -> String {
    format!(
        "cannot open the common Git directory {}. Ask the user to check the path in {} \
         and the directory permissions",
        dir.display(),
        file.display()
    )
}

/// The refusal when a symlink inside a write root lies on the way to a protected path.
pub(crate) fn sandbox_protected_symlink(path: &std::path::Path) -> String {
    format!(
        "{} is a symlink inside a writable directory on the way to files the sandbox protects \
         (the program's settings and data, the home's profiles and secrets): the sandbox can \
         protect what it points to but not the link itself, so no sandboxed command runs while \
         it is there. Tell the user",
        path.display()
    )
}

/// The refusal when the session's private `/tmp` cannot be made or was replaced.
pub(crate) fn sandbox_private_tmp(
    dir: &std::path::Path,
    problem: &crate::sandbox::bwrap::TmpProblem,
) -> String {
    use crate::sandbox::bwrap::TmpProblem;
    let why = match problem {
        TmpProblem::NoDataDir => "the session has no data directory".to_owned(),
        TmpProblem::Overlap(path) => {
            return format!(
                "the private temporary directory {} conflicts with the read-only mount {}. \
                 Ask the user to check the sandbox and Git paths",
                dir.display(),
                path.display()
            );
        }
        TmpProblem::ReadOnly => "its file system is read-only".to_owned(),
        TmpProblem::NoExec => "its file system is mounted noexec".to_owned(),
        TmpProblem::Replaced => "it is no longer the directory the session made".to_owned(),
        TmpProblem::Io(e) => format!("it could not be made: {e}"),
    };
    format!(
        "the sandbox's private /tmp at {} cannot be used ({why}), so no sandboxed command runs. \
         Tell the user",
        dir.display()
    )
}

/// `exec`: a call asked to run without the sandbox, and nobody can confirm it.
pub(crate) const UNSANDBOXED_NON_INTERACTIVE: &str = "Run without a user interface: nobody can \
     confirm a run without the sandbox, the command was not run";

// ---- Refresh notes after the preamble (`engine.rs`).
pub(crate) const RESUMED_NOTE: &str =
    "The session was resumed: read files again before you edit them.";

pub(crate) const UNKNOWN_CALL: &str =
    "It is unknown whether this call ran. Check the current state before repeating it.";

pub(crate) fn finished_call(preview: &str) -> String {
    format!(
        "This call ran in the previous session. The full result is unavailable. \
         Check the current state before repeating it.\nSaved output preview:\n{preview}"
    )
}

/// In front of a message the user typed while the model was working.
pub(crate) const STEER_NOTE: &str = "(The user sent this message while you were working on the \
     task. Take it into account now and go on with the task, unless the message says otherwise.)";

/// In front of a `/btw` question.
pub(crate) const BTW_NOTE: &str = "(A side question of the user. Answer it now, briefly, from what \
     you already know in this conversation. You have no tools here: call none. Do not go on with \
     the task.)";

/// After `/rewind` of the conversation, of the files or of both.
pub(crate) const REWOUND_NOTE: &str = "The user went back to an earlier state: files may differ \
     from what you remember. Read files again before you edit them.";

const SAVED_PLAN: &str = "Current plan from the session journal:";

/// A resume refreshes the preamble even when the conversation was never compacted.
pub(crate) fn resumed_plan(explanation: Option<&str>) -> String {
    match explanation.filter(|e| !e.trim().is_empty()) {
        Some(text) => format!("{SAVED_PLAN}\n{text}"),
        None => SAVED_PLAN.to_owned(),
    }
}

/// A saved plan already has a heading. A live plan only needs one after compaction.
pub(crate) fn plan_note(explanation: Option<&str>, items: &[crate::protocol::PlanItem]) -> String {
    use crate::protocol::PlanStatus;
    let heading = "Current plan (kept over the compaction of the conversation):";
    let mut out = match explanation.filter(|e| !e.trim().is_empty()) {
        Some(text) if text.starts_with(SAVED_PLAN) => text.to_owned(),
        Some(text) => format!("{heading}\n{text}"),
        None => heading.to_owned(),
    };
    for item in items {
        let mark = match item.status {
            PlanStatus::Pending => "[ ]",
            PlanStatus::InProgress => "[~]",
            PlanStatus::Completed => "[x]",
        };
        out.push_str(&format!("\n{mark} {}", item.step));
    }
    out
}

// ---- Results of refused and closed calls (`refusal.rs`, `engine.rs`).
pub(crate) const INTERRUPTED: &str = "Interrupted by the user";
pub(crate) const NOT_STARTED: &str = "The call was not run because the turn was interrupted";
pub(crate) const TOOL_GONE: &str =
    "This tool is no longer available. Do not retry it until it is listed again.";
pub(crate) const APPROVAL_REFUSED: &str =
    "The call was not run because the service refused the approval request";
pub(crate) const PLAN_LEFT: &str =
    "The user did not approve the plan and stopped the turn. The mode is still plan";
pub(crate) const NON_INTERACTIVE: &str =
    "Run without a user interface: the action is not allowed by the permission mode";
pub(crate) const AGENT_FINISHING: &str = "The call was not run: the user asked you to finish. \
     Call no more tools and answer with what you have";
pub(crate) const USER_DENIED: &str = "The user refused to run this call";
pub(crate) const CLOSED_BEFORE_INPUT: &str = "The call was not run: the user sent a new message";
pub(crate) const ROUND_LIMIT_STOP: &str = "Turn stopped: the limit of rounds per turn was reached \
     and the user did not allow going on";
pub(crate) const SERVER_LIMIT_STOP: &str = "Turn stopped: the limit of server tool calls in a row \
     without confirmation was reached and the user did not allow going on";

/// The `error` result for arguments that are not JSON.
pub(crate) fn bad_arguments(error: &str) -> String {
    format!("The call arguments are not JSON: {error}")
}

// Permission refusals (`refusal::DenyReason`).
pub(crate) const SECRET_FILE: &str =
    "access to files with secrets and to the program's key is denied";
pub(crate) const DENIED_BY_RULE: &str = "denied by the rule";
pub(crate) const EDIT_PATH_UNKNOWN: &str =
    "The edit path could not be verified. Use the full directory names.";
pub(crate) fn ownership_unknown(dir: &str) -> String {
    format!(
        "Edit refused. Could not finish checking 1C objects in directory {dir}. Ask the user \
         how to proceed. The user can disable the entire check with support = \"off\" in the \
         [onec] section of their config.toml."
    )
}
pub(crate) const PLAN_READ_ONLY: &str = "plan mode allows only reading";
pub(crate) const PLAN_MCP_NOT_ALLOWED: &str = "in plan mode MCP tools run only with an explicit \
     allow rule (for example, allow = [\"mcp__server__*\"])";
pub(crate) const OUTSIDE_PROJECT: &str = "outside the project directory";

// Vendor support of a 1C configuration (`onec::support`).
pub(crate) fn vendor_lock(objects: &[LockedObject]) -> String {
    let states = support::by_state(objects).into_iter();
    let states =
        states.map(|(state, names)| format!("{}: {}", vendor_lock_state(state), names.join(", ")));
    let states: Vec<String> = states.collect();
    let mut out = format!(
        "{}. The change is not made: a change of what is locked may fail to load, and a vendor \
         update would overwrite it. Do not work around this with a command. Make the change in a \
         configuration extension, or ask the user what to do",
        states.join("; ")
    );
    if support::unsure(objects) {
        out.push_str(
            ". The user can allow such a change by answering the question in an interactive \
             session (not in `exec`), or switch the whole check off with support = \"off\" in the \
             [onec] section of the user's config.toml",
        );
    }
    out
}
fn vendor_lock_state(state: ObjectSupport) -> &'static str {
    match state {
        ObjectSupport::Closed => "the configuration is on vendor support and closed for changes",
        ObjectSupport::Unknown => {
            "the vendor support file cannot be read, so it is not known whether this is locked"
        }
        ObjectSupport::PartsLocked => {
            "the file of the object also describes parts of it that are on vendor support and \
             locked (an attribute, a form or a command, for example), and it is not known whether \
             the change touches them"
        }
        ObjectSupport::Undescribed => {
            "the description of the object is missing, damaged, longer than 16 MiB or about another \
             object, so it is not known whether the object or a part of it is on vendor support \
             and locked (to add a new object, write its description first, then name it in the \
             file of its owner)"
        }
        ObjectSupport::SupportFile => {
            "the program reads from this file what is on vendor support and locked, and a change \
             of it can lift the locks"
        }
        _ => "on vendor support and locked",
    }
}
pub(crate) const SUPPORT_PARTS_LOCKED: &str = "may be changed, but some of its parts (attributes, \
     forms or commands, for example) are locked, so a change of the file that describes it needs \
     the consent of the user";
pub(crate) const SUPPORT_UNDESCRIBED: &str = "unknown, the description of the object is damaged, too \
     long or about another object; a change needs the consent of the user";
pub(crate) const SUPPORT_FILE: &str = "the file the vendor support is read from; a change needs \
     the consent of the user";
pub(crate) const SUPPORT_LOCKED: &str = "locked; change it through a configuration extension";
pub(crate) const SUPPORT_CLOSED: &str = "locked, the whole configuration is closed for changes; \
     change it through a configuration extension";
pub(crate) const SUPPORT_EDITABLE: &str = "on support, may be changed";
pub(crate) const SUPPORT_REMOVED: &str = "removed from support, may be changed";
pub(crate) const SUPPORT_OWN: &str = "not an object of the vendor, may be changed";
pub(crate) const SUPPORT_UNKNOWN: &str = "unknown, the vendor support file is not readable; a \
     change needs the consent of the user";

/// Replaces the middle of a long tool result (`tool::truncate_middle`).
pub(crate) fn omitted(chars: usize) -> String {
    format!("[… {chars} characters omitted …]")
}

pub(crate) fn batch_cut(chars: usize) -> String {
    format!(
        "\n[Result truncated. {chars} characters omitted here. Lines in this gap were not shown, \
         even if a range below includes them. Read files in smaller ranges or by page. \
         Use command_output with the saved output ID if given. Do not rerun commands or \
         repeat other actions just to recover output.]\n"
    )
}

pub(crate) fn picture(what: &str) -> String {
    format!(
        "{what} is a picture. This tool cannot read pictures. Only the user can attach an image. \
         Ask the user to attach it or describe it."
    )
}

// ---- 1C project (`onec`): the root lines and the 1C section of the preamble.
pub(crate) const ONEC_KIND_CONFIGURATION: &str = "Configuration";
pub(crate) const ONEC_KIND_EXTENSION: &str = "Extension";
pub(crate) const ONEC_KIND_EXTERNAL_PROCESSOR: &str = "External data processor";
pub(crate) const ONEC_KIND_EXTERNAL_REPORT: &str = "External report";
pub(crate) const ONEC_FORMAT_CONFIGURATOR: &str = "Configurator dump";
pub(crate) const ONEC_FORMAT_EDT: &str = "EDT project";
pub(crate) const ONEC_PATH: &str = "directory";
pub(crate) const ONEC_FILE: &str = "file";
pub(crate) const ONEC_COMPATIBILITY: &str = "compatibility";
pub(crate) const ONEC_PLATFORM: &str = "platform";

/// The last line of the root list when not all roots fit.
pub(crate) fn onec_more_roots(n: usize) -> String {
    format!("- … and {n} more")
}

/// The 1C section of the preamble; `{roots}` is the list of roots, one `- …` line each.
pub(crate) const ONEC_PREAMBLE: &str = "1C:Enterprise project. Found:
{roots}
Rules for 1C:
- Write BSL code with Russian keywords, in the style of the module being changed.
- Do not change uuid values or the generated XML/MDO structure by hand unless asked.
- Change an object locked by vendor support through a configuration extension, not in place.
- Keep the file encoding and BOM.
- After changing BSL code, check the changed procedure with the server syntax check.
- For questions about the platform and the standard library, search ITS instead of guessing.
- Find metadata objects with the 1C tools (metadata_list, metadata_object, bsl_outline, \
form_outline) if they are available, not by reading the whole dump.";

pub(crate) fn agent_request(name: &str, task: &str) -> String {
    format!("Start one run_agent with agent \"{name}\" for this task:\n{task}")
}

pub(crate) fn research_request(question: &str) -> String {
    format!("Start one run_agent with role \"research\" to answer this question:\n{question}")
}

// ---- The commands that are an instruction (`prompts.rs`).
/// Between the line the user typed and the instruction.
pub(crate) const COMMAND_MARK: &str = "\n\n[naparnik command]\n";
/// The marks around a file in the user's message ([`crate::attached_file`]); its name and `">` stand
/// between.
pub(crate) const FILE_OPEN: &str = "\n<attached_file path=\"";
pub(crate) const FILE_CLOSE: &str = "\n</attached_file>\n";
/// Between the task of `exec --output-schema` and the program's request with the schema.
pub(crate) const SCHEMA_MARK: &str = "\n\n[naparnik output schema]\n";
pub(crate) const COMMAND_LANGUAGE: &str = "Answer in the language the user has been writing in; \
if this command is their first message, answer in Russian.";
pub(crate) const INIT_COMMAND: &str = "Write AGENTS.md at the project root: what an agent needs \
to work here and cannot see at a glance. First look at the build and package files, the layout, \
tests, CI, linters, README and contributor rules.
- If AGENTS.md or .workmate/WORKMATE.md exists, read it first and add to it (AGENTS.md if both \
exist) with edit_file. Never remove or rewrite the user's lines.
- Include the commands to build, test and lint (only ones found in the project), the layout, the \
conventions and the traps. Under 60 lines, no generic advice, nothing guessed.
- For a 1C configuration dump name the kind of dump and the main subsystems.
- Write in the language of the project's own documents.
Text after /init is the user's wish for the file.";
pub(crate) const REVIEW_COMMAND: &str = "Review changes. Change nothing: no edits, and only \
commands that read (editing and MCP tools are refused in this turn).
The target is the text after /review:
- none: uncommitted changes: `git status --porcelain --untracked-files=all`, `git diff HEAD`, and \
read every untracked file;
- a branch: `git diff --merge-base <branch>`;
- a commit: `git show <commit>`.
Check a target with `git rev-parse --verify` first. If it is neither a branch nor a commit, or \
there is no repository, say so and stop.
Read the code around the changes. Report only real problems, most serious first, each as \
`path:line`, what goes wrong and a suggested fix. No style remarks, no praise. Finding none is a \
valid result: say there are no remarks.";
pub(crate) const COMMIT_COMMAND: &str = "Commit the current work. First read `git status`, the \
staged and unstaged diff and `git log -10`. If there is no repository or nothing to commit, say \
so and stop.
- If the user has already staged files, commit just those. Otherwise stage by name the files that \
belong together: never `git add -A` or `git add .`.
- Never stage or commit a file whose name suggests secrets (.env, keys, tokens, passwords), even \
if already staged: tell the user.
- If unrelated changes are mixed, ask which to commit and stop.
- Write the message in the language and style of the log; text after /commit is a hint for it. No \
attribution or co-author lines unless the project's rules ask for them.
- Do not push, amend or use --no-verify.
Then give the commit's subject and what was left out.";
/// The refusal of a changing call in a `/review` turn (`refusal::DenyReason`).
pub(crate) const REVIEW_READ_ONLY: &str = "this is a /review turn, it changes no files: editing \
and MCP tools are refused; report the problem instead";
/// The refusal of `RenameChat` once the user has named the session (`/rename`).
pub(crate) const TITLE_IS_THE_USERS: &str = "The user named this conversation. Do not rename it.";
// ---- The user's own `!` commands (`engine/user_command.rs`).
pub(crate) const NO_RUN_COMMAND: &str = "run_command is not available in this session";
const USER_COMMANDS: &str = "The user ran the commands below themselves, by typing `!`: you did \
     not call them. Their output is context for the message that follows.";

/// One command the user ran, with its result.
pub(crate) fn user_command(command: &str, result: &str) -> String {
    let result = result.trim_end();
    format!("<user_command>\n$ {command}\n{result}\n</user_command>")
}

/// The preamble (if one is due) followed by the user's own commands (if any).
pub(crate) fn with_user_commands(preamble: Option<&str>, commands: &[String]) -> Option<String> {
    if commands.is_empty() {
        return preamble.map(str::to_owned);
    }
    let block = format!("{USER_COMMANDS}\n{}", commands.join("\n"));
    Some(match preamble {
        Some(preamble) => format!("{preamble}\n\n{block}"),
        None => block,
    })
}
