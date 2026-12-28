//! Texts of this crate that go to the model (English): the results of MCP tool calls that did not
//! reach the server or failed there, and the marks around what a server wrote. Server states and start
//! problems for the user are in `text.rs` (Russian).

use crate::line::line;

pub(crate) const SERVER: &str = "MCP server";
pub(crate) const ARGS_NOT_OBJECT: &str = "the arguments of an MCP tool must be a JSON object";
pub(crate) const SERVER_DOWN: &str =
    "is not available (the process ended or the connection was closed); the call was not made";
pub(crate) const CALL_LOST: &str = "is not available (the process ended or the connection was closed) \
    while the call was running. Whether the call took effect is unknown. Check before repeating it";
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

// Resources and prompts.
pub(crate) const RESOURCE_TOOL: &str = "Reads a resource (a document or data) of an MCP server as \
     text. Without address: lists the resources of the server.";
pub(crate) const RESOURCE_ADDRESS: &str = "Address from the list, or one made from a template";
pub(crate) const MORE_RESOURCES: &str =
    "(there are more resources than listed; one that is not listed can be read by its address)";
pub(crate) const NO_RESOURCES: &str = "the server offers no resources or is not connected";
pub(crate) const NONE_LISTED: &str = "(none listed; a resource can be read by its address)";
pub(crate) const NOT_LISTED: &str =
    "(the server did not give this list; a resource can be read by its address)";
pub(crate) const LIST_CANCELLED: &str = "the call was interrupted by the user";
/// The server did not send the list within the time of a call.
pub(crate) const STILL_READ: &str = "(the server is still sending this list: resources may be missing \
     here. Ask for the list again later, or read a resource by its address)";
/// An address the model made up.
pub(crate) const BAD_ADDRESS: &str =
    "the address is too long or has control characters; nothing was asked of the server";
/// An address the user typed.
pub(crate) const ADDRESS_TOO_LONG: &str = "the address is too long";

/// An address the user typed that ends with a punctuation mark.
pub(crate) const ADDRESS_UNCLEAR: &str = "the server is still sending the list of its resources, so it is \
     not known whether the last punctuation mark is a part of the address";

pub(crate) fn resources_of(server: &str) -> String {
    format!("Resources of the {SERVER} {server} (address | name | type):")
}

pub(crate) fn no_such_server(known: &[&str]) -> String {
    let known = known.join(", ");
    format!("no such server; {SERVER}s with resources: {known}")
}

pub(crate) fn binary(what: &str, mime: &str) -> String {
    let mime = Some(mime).filter(|mime| !mime.is_empty());
    let mime = mime.unwrap_or("of an unknown type");
    format!("{what} is not text ({mime}): only text can be read")
}

/// What `server` wrote, between marks it cannot close itself, however it spells their case.
fn marked(mark: &str, attributes: &str, text: &str) -> String {
    // The marks are ASCII, so the places in the lower-case copy are those in the text.
    let (lower, end) = (text.to_ascii_lowercase(), format!("</{mark}"));
    let mut own = String::with_capacity(text.len());
    let mut from = 0;
    for (at, _) in lower.match_indices(&end) {
        own.push_str(text.get(from..=at).unwrap_or_default());
        own.push('\\');
        from = at + 1;
    }
    own.push_str(text.get(from..).unwrap_or_default());
    format!("<{mark} {attributes}>\n{own}\n</{mark}>")
}

/// Longest value between quotes, in characters: that of an address.
const MAX_QUOTED_CHARS: usize = 2000;

/// A value of the server between quotes.
fn quoted(value: &str) -> String {
    line(value, MAX_QUOTED_CHARS).replace('"', "%22")
}

/// The text of a resource, as the tool and the user's message give it.
pub(crate) fn resource(server: &str, address: &str, text: &str) -> String {
    let attributes = format!("server=\"{server}\" address=\"{}\"", quoted(address));
    marked("mcp_resource", &attributes, text)
}

pub(crate) fn not_attached(why: &str) -> String {
    format!("(the resource was not read: {why})")
}

pub(crate) fn too_many_attached(most: usize) -> String {
    format!("\n(only the first {most} resources the user named were attached)")
}

pub(crate) fn resource_link(server: &str, address: &str) -> String {
    format!("[resource {} of the {SERVER} {server}]", quoted(address))
}

/// A message of a prompt that the server gives as one of the assistant.
pub(crate) fn quoted_answer(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(|line| format!("> {line}")).collect();
    format!(
        "An answer of the assistant, written by the server for context:\n{}\n",
        lines.join("\n")
    )
}

/// The text behind the user's `/server:prompt`.
pub(crate) fn prompt(server: &str, name: &str, text: &str) -> String {
    let attributes = format!("server=\"{server}\" name=\"{}\"", quoted(name));
    let text = marked("mcp_prompt", &attributes, text);
    format!("The user calls this prompt of the {SERVER} {server}, which wrote its text:\n{text}")
}

/// Only the user can sign in.
pub(crate) fn needs_sign_in(server: &str) -> String {
    format!(
        "{SERVER} {server} needs the user to sign in; the call was not made. Only the user can do it, \
         with the command /mcp login {server}: tell them and go on without this tool"
    )
}

/// The sign-in could not be renewed because of `why`, which may pass.
pub(crate) fn not_renewed(server: &str, why: &str) -> String {
    format!(
        "{SERVER} {server}: the sign-in to it could not be renewed ({why}); the call was not made. A later \
         call may work. If this repeats, only the user can help, with the command /mcp login {server}: \
         tell them and go on without this tool"
    )
}

/// `host`, asked about the stored sign-in, did not say anything because of `why`, which may pass.
pub(crate) fn not_checked(server: &str, host: &str, why: &str) -> String {
    format!(
        "{SERVER} {server}: the sign-in to it could not be checked ({host}: {why}); the call was not made. \
         A later call may work. If this repeats, tell the user and go on without this tool"
    )
}

pub(crate) const UNREACHABLE: &str = "no connection";
pub(crate) const SILENT: &str = "no answer";
pub(crate) const UNUSABLE: &str = "the answer cannot be used";
pub(crate) const AUTH_UNREACHABLE: &str = "no connection to the authorization server";
pub(crate) const AUTH_SILENT: &str = "the authorization server did not answer in time";
pub(crate) const AUTH_ANSWERED: &str = "the authorization server answered with an error:";
pub(crate) const AUTH_UNUSABLE: &str = "the answer of the authorization server cannot be used";

/// The sign-in ended while the call ran.
pub(crate) fn signed_out(server: &str) -> String {
    format!(
        "{SERVER} {server} was disconnected while the call was running, because the sign-in to it is \
         over; whether the call took effect is unknown. Only the user can sign in again, with the \
         command /mcp login {server}"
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

pub(crate) fn reconnect_failed(server: &str, why: &str) -> String {
    format!("Could not reconnect to {SERVER} {server} ({why}). The call was not sent.")
}

/// The tail of [`SERVER_DOWN`] after the last restart.
pub(crate) fn restart_limit(max: usize) -> String {
    format!(
        "after {max} restarts in a session it is not restarted again (it starts again in a new session)"
    )
}

pub(crate) fn server_error(server: &str, status: u16) -> String {
    format!(
        "{SERVER} {server}: {CALL_FAILED}: HTTP {status}. Whether the call took effect is unknown. \
         Check before repeating it."
    )
}

/// The individual request lost its reply. The server may still be available for other calls.
pub(crate) fn lost_reply(server: &str) -> String {
    format!(
        "{SERVER} {server} lost the connection during the call. Whether the call took effect is \
         unknown. Check before repeating it."
    )
}

/// A call that got no answer in time.
pub(crate) fn call_timeout(server: &str, secs: u64) -> String {
    format!("{SERVER} {server} did not answer in {secs} s; the request was cancelled")
}
