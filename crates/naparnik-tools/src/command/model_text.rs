//! Model-facing strings of `run_command` and `update_plan` (English).
//!
//! Kept apart from the crate-wide `model_text.rs` of the file tools so both can grow independently.

// --- run_command ---

#[cfg(unix)]
pub(crate) const RUN_DESCRIPTION: &str = "Runs a command with sh -c; stdin is closed.";
#[cfg(windows)]
pub(crate) const RUN_DESCRIPTION: &str = "Runs a PowerShell command; stdin is closed.";
#[cfg(not(any(unix, windows)))]
pub(crate) const RUN_DESCRIPTION: &str = "Runs a shell command; stdin is closed.";

pub(crate) const PARAM_TIMEOUT: &str = "Default 120, at most 600";
pub(crate) const PARAM_UNSANDBOXED: &str =
    "true: run outside the sandbox (network, writes outside the project); needs reason";
pub(crate) const PARAM_REASON: &str = "Why unsandboxed is needed";
pub(crate) const BAD_UNSANDBOXED: &str = "the unsandboxed argument must be true or false";
pub(crate) const NO_REASON: &str =
    "unsandboxed: true needs the reason argument: a non-empty string with the reason";
pub(crate) const UNSANDBOXED_NOT_APPROVED: &str =
    "the run without the sandbox was not approved, the command was not run";

// Background commands.

pub(crate) const PARAM_BACKGROUND: &str =
    "true: do not wait; returns an id for command_output and command_stop";
pub(crate) const OUTPUT_DESCRIPTION: &str = "New output of a background command; wait_sec: wait \
     up to that long for some. A kept output comes in parts: offset starts at that character, \
     search (plain text) at the line of its next match.";
pub(crate) const BAD_OFFSET: &str = "the offset argument must be the number of a character";
pub(crate) const BAD_SEARCH: &str = "the search argument must be a non-empty string";
pub(crate) const ONLY_KEPT: &str = "offset and search are only for a kept output, this id is a \
     background command: call without them for its new output";
pub(crate) const STOP_DESCRIPTION: &str = "Stops a background command.";
pub(crate) const BAD_BACKGROUND: &str = "the background argument must be true or false";
pub(crate) const BAD_ID: &str = "the id argument must be the number of a background command";
pub(crate) const BAD_WAIT: &str = "the wait_sec argument must be a whole number of seconds";
pub(crate) const NO_BACKGROUND: &str = "background commands are not available here, the command \
     was not run: run it without background, it has to end by itself";
pub(crate) const NO_ROOM: &str = "too many background commands are running, the command was not \
     run: stop one with command_stop first";
pub(crate) const STILL_RUNNING: &str = "still running";
pub(crate) const NO_NEW_OUTPUT: &str = "(no new output)";
pub(crate) const STOPPED: &str = "exit code: none - stopped";

pub(crate) fn started_in_background(id: u32) -> String {
    format!("running in the background, id {id}")
}

pub(crate) fn moved_to_background(id: u32, output: &str) -> String {
    format!(
        "exit code: none - the user moved the command to the background, where it goes on \
         running, id {id}; output so far:\n{output}"
    )
}

pub(crate) fn unknown_id(id: u64) -> String {
    format!(
        "there is no background command {id} and no kept output with this id: the oldest ones are \
         dropped, and none outlives its session"
    )
}

pub(crate) fn output_dropped(bytes: usize) -> String {
    format!("[{bytes} bytes of older output were dropped]")
}

pub(crate) const NO_COMMAND: &str = "the command argument is missing: a non-empty string is needed";
pub(crate) const BAD_TIMEOUT: &str =
    "the timeout_sec argument must be a positive number of seconds";
pub(crate) const BAD_CWD_ARG: &str = "the cwd argument must be a string";
pub(crate) const CWD_MISSING: &str = "the working directory does not exist or is not a directory";
pub(crate) const SPAWN_FAILED: &str = "the command could not be started";
pub(crate) const PIPE_FAILED: &str = "the pipe for the command's output could not be created";
pub(crate) const WAIT_FAILED: &str = "waiting for the command to finish failed";

/// The start of a command under the Windows sandbox failed (`windows::child`).
#[cfg(windows)]
pub(crate) const SANDBOX_NOT_STARTED: &str = "[sandbox] the command was not started";
#[cfg(windows)]
pub(crate) const PROGRAM_NOT_FOUND: &str = "program not found";
#[cfg(any(windows, test))]
pub(crate) const BATCH_ARGUMENT: &str =
    "a batch file cannot get an argument with a quote, a percent sign or a line end";

/// First line of a finished command.
pub fn exit_code_line(code: i32) -> String {
    format!("exit code: {code}")
}

/// First line of a command ended by a signal (Unix), shell-style code `128 + signal`.
#[cfg(unix)]
pub(crate) fn exit_signal_line(signal: i32) -> String {
    format!("exit code: {} (killed by signal {signal})", 128 + signal)
}

pub(crate) const EXIT_UNKNOWN: &str = "exit code: unknown";

/// First line when the timeout fired.
pub(crate) fn timed_out_line(secs: u64) -> String {
    format!(
        "exit code: none - the command did not finish in {secs} s and was stopped by the \
         timeout, the processes were killed; output before the stop:"
    )
}

/// First line when the user interrupted the turn.
pub(crate) const CANCELLED_LINE: &str = "exit code: none - the command was interrupted by the \
     user, the processes were killed; output before the stop:";

/// Replaces the middle of a long output, on a line of its own (same wording as
/// `naparnik_core::tool::truncate_middle`).
pub(crate) fn omitted_marker(chars: usize) -> String {
    format!("[… {chars} characters omitted …]")
}

/// [`omitted_marker`] for an output that stays readable under `id`.
pub(crate) fn omitted_kept(chars: usize, id: u32) -> String {
    format!(
        "[… {chars} characters omitted; command_output with id {id} gives the whole output in \
         parts, offset or search starts one there …]"
    )
}

// --- update_plan ---

pub(crate) const PLAN_DESCRIPTION: &str =
    "Updates the plan the user sees; pass the whole list of steps each time.";

pub(crate) const PLAN_OK: &str = "ok";
pub(crate) const PLAN_NOT_ARRAY: &str = "the plan argument must be an array of steps";
pub(crate) const PLAN_BAD_EXPLANATION: &str = "the explanation argument must be a string";

pub(crate) fn plan_item_not_object(index: usize) -> String {
    format!(
        "step {}: an object with the fields step and status is needed",
        index + 1
    )
}

pub(crate) fn plan_empty_step(index: usize) -> String {
    format!(
        "step {}: the step field must be a non-empty string",
        index + 1
    )
}

pub(crate) fn plan_bad_status(index: usize) -> String {
    format!(
        "step {}: the status field must be one of: pending, in_progress, completed",
        index + 1
    )
}
