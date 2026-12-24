//! What [`super::OAuthMcpServer`] does: its [`OAuthScript`].

use crate::mcp::McpScript;

/// How the server behaves; may be changed while it runs ([`super::OAuthMcpServer::script`]).
#[derive(Debug, Clone)]
pub struct OAuthScript {
    /// What the addresses of the OAuth metadata answer.
    pub metadata: Metadata,
    /// Registers clients.
    pub registration: Registration,
    /// The user says no.
    pub refuse: bool,
    /// `expires_in` of the tokens, in seconds.
    pub expires_in: u64,
    /// Another token endpoint than its own.
    pub token_endpoint: Option<String>,
    /// No tokens; the error quotes everything that was sent.
    pub quoting: bool,
    /// The token endpoint does not answer until this changes.
    pub tokens_wait: bool,
    /// What the token endpoint does with a refresh; one that fails leaves the refresh token good.
    pub refresh: Refresh,
    /// The access token is over at the request with this method of the protocol (`tools/list`) that comes
    /// after so many others with it; once.
    pub over_at: Option<(&'static str, usize)>,
    /// Only requests with these methods need a token; none named: every request does.
    pub protected: &'static [&'static str],
    /// The first requests with these methods wait for each other before `/mcp` looks at their tokens.
    pub together: &'static [&'static str],
    /// What `/mcp` does with a request, whoever asks.
    pub answers: Answers,
    /// What a 401 of `/mcp` says about the way to sign in.
    pub challenge: Challenge,
    /// The tools behind `/mcp`, for the connections made from now on.
    pub tools: McpScript,
}

/// The OAuth metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metadata {
    Published,
    /// 404.
    Missing,
    /// 503.
    Failing,
    /// 503 with a page of two megabytes.
    FailingAtLength,
    /// The connection is closed without an answer.
    Dropped,
    /// No answer until this changes.
    Stalled,
}

/// Whether the server registers clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registration {
    None,
    Public,
    /// They get a secret and have to show it for a token.
    WithSecret,
}

/// How a refresh ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    Normally,
    /// With this status and OAuth error.
    Fails(u16, &'static str),
    /// The connection is closed without an answer.
    Dropped,
    /// The tokens are replaced at once, but the answer with the new ones does not come until this changes.
    HeldBack,
}

/// How `/mcp` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answers {
    Normally,
    /// Not until this changes.
    Stalled,
    /// 401 as always, but who has the valid token waits until this changes.
    OnlyRefusals,
    /// With a redirect (307) to this address.
    MovedTo(String),
    /// With this status and body.
    Broken(u16, String),
}

/// The `WWW-Authenticate` header of a 401.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Challenge {
    /// It names the metadata.
    Full,
    /// `Bearer` alone.
    Plain,
    /// There is none.
    Missing,
}

impl Default for OAuthScript {
    fn default() -> Self {
        Self {
            metadata: Metadata::Published,
            registration: Registration::Public,
            refuse: false,
            expires_in: 3600,
            token_endpoint: None,
            quoting: false,
            tokens_wait: false,
            refresh: Refresh::Normally,
            over_at: None,
            protected: &[],
            together: &[],
            answers: Answers::Normally,
            challenge: Challenge::Full,
            tools: McpScript::default(),
        }
    }
}
