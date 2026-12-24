//! The names by which the permission policy and the hooks know a call: a tool by its own, and a call
//! that reaches an MCP server without being one of its tools (reading a resource) also as one of all
//! that the server's tools do.

use super::MCP_TOOL_PREFIX;

/// Stands between the server and the tool in the name of such a call. Names of tools are of latin
/// letters, digits, `_` and `-` ([`super::is_valid_tool_name`]), so no tool of a server has a name
/// with it, and no rule can be written with it.
const MARK: char = ':';

/// The name of a call of `tool` that reaches the MCP server `server`, for
/// [`super::Tool::decided_as`]: `mcp__<server>__:<tool>`.
pub fn server_call_name(server: &str, tool: &str) -> String {
    format!("{MCP_TOOL_PREFIX}{server}__{MARK}{tool}")
}

/// The names a rule or a hook may match for the call `name`: a tool has only its own. A call of
/// [`server_call_name`] has the one of its tool, and `mcp__<server>__:`, which a pattern matches only
/// if it takes every tool of the server (`mcp__<server>__*`, `mcp__*`).
pub fn known_names(name: &str) -> impl Iterator<Item = &str> {
    let (all, own) = match name.find(MARK) {
        Some(at) => (name.get(..=at), name.get(at + MARK.len_utf8()..)),
        None => (None, Some(name)),
    };
    own.into_iter().chain(all)
}

/// The server and the tool of a call of [`server_call_name`].
pub(crate) fn server_call(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.strip_prefix(MCP_TOOL_PREFIX)?.split_once(MARK)?;
    Some((server.strip_suffix("__")?, tool))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_to_a_server_is_known_by_two_names() {
        let name = server_call_name("a-b", "reader");
        let names: Vec<&str> = known_names(&name).collect();
        assert_eq!(names, ["reader", "mcp__a-b__:"]);
        assert_eq!(server_call(&name), Some(("a-b", "reader")));
        for tool in ["reader", "mcp__a-b__reader"] {
            assert_eq!(known_names(tool).collect::<Vec<_>>(), [tool]);
            assert_eq!(server_call(tool), None);
        }
    }
}
