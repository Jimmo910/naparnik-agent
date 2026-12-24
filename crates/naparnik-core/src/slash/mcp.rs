//! `/mcp` and its arguments.

pub(super) mod text;

/// What `/mcp` does. Only the user signs in: no tool of the model does it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpCommand {
    /// `/mcp`: the servers, their state and tool counts.
    Show,
    /// `/mcp login <server>`: sign in to the server through the browser.
    Login(String),
    /// `/mcp logout <server>`: forget the sign-in.
    Logout(String),
    /// `/mcp resources [server]`: the resources of the servers, or of one.
    Resources(Option<String>),
}

impl McpCommand {
    pub(super) fn parse(arg: &str) -> Option<Self> {
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words[..] {
            [] => Some(Self::Show),
            ["login", server] => Some(Self::Login(server.to_owned())),
            ["logout", server] => Some(Self::Logout(server.to_owned())),
            ["resources"] => Some(Self::Resources(None)),
            ["resources", server] => Some(Self::Resources(Some(server.to_owned()))),
            _ => None,
        }
    }
}
