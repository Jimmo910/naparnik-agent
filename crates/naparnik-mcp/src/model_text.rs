//! Texts of this crate that go to the model (English): the results of MCP tool calls that did not
//! reach the server or failed there. Server states and start problems for the user are in
//! `text.rs` (Russian).

pub(crate) const SERVER: &str = "MCP server";
pub(crate) const ARGS_NOT_OBJECT: &str = "the arguments of an MCP tool must be a JSON object";
pub(crate) const SERVER_DOWN: &str =
    "is not available (the process ended or the connection was closed); the call was not made";
pub(crate) const RESTART_FAILED: &str = "could not be restarted";
pub(crate) const START_TIMEOUT: &str = "did not answer within the startup timeout";
pub(crate) const CALL_FAILED: &str = "call failed";
pub(crate) const CALL_CANCELLED: &str =
    "the call was interrupted by the user; a cancellation was sent to the server";
pub(crate) const NO_CONTENT: &str = "(the tool returned no text)";
pub(crate) const NON_TEXT: &str = "[non-text content skipped:";

pub(crate) const NO_SANDBOX: &str = "its settings ask for the command sandbox, which does not work \
     here (the user sees why in naparnik doctor)";
/// The sandbox panicked while it prepared the start.
pub(crate) const SANDBOX_BROKE: &str = "an internal error while the sandbox was being prepared";

/// Only the user can sign in.
pub(crate) fn needs_sign_in(server: &str) -> String {
    format!(
        "{SERVER} {server} needs the user to sign in; the call was not made. Only the user can do it, \
         with the command /mcp login {server}: tell them and go on without this tool"
    )
}

/// The `cwd` of a server is not there in its sandbox.
pub(crate) fn dir_not_visible(dir: &str) -> String {
    format!(
        "its working directory {dir} is not visible in the sandbox; unless it is a closed place, the \
         user can open it with readable in [sandbox] of the user settings"
    )
}

/// A project file named in the command of a project server is not the trusted one.
pub(crate) fn file_changed(file: &str) -> String {
    format!(
        "the project file {file} in its command is not the one the user trusted; the user can \
         check it and confirm it with /trust"
    )
}

/// The tail of [`SERVER_DOWN`] after the last restart.
pub(crate) fn restart_limit(max: usize) -> String {
    format!(
        "after {max} restarts in a session it is not restarted again (it starts again in a new session)"
    )
}

/// A call that got no answer in time.
pub(crate) fn call_timeout(server: &str, secs: u64) -> String {
    format!("{SERVER} {server} did not answer in {secs} s; the request was cancelled")
}
