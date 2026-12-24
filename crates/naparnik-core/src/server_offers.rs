//! What the MCP servers of a session offer the user besides tools: prompts, called as the commands
//! `/<server>:<prompt>`, and resources, attached to a message with `@<server>:<address>`. The servers
//! are in `naparnik-mcp`; the parser of commands ([`crate::workmate::Catalog`]), the engine
//! ([`crate::engine::EngineConfig::offers`]) and the front ends know this contract only.

use async_trait::async_trait;

use crate::protocol::Event;
use crate::workmate::Invocation;

/// A prompt as a command. All texts are the server's, on one line, cut and without control
/// characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptCommand {
    /// `server:prompt`, without the slash.
    pub name: String,
    /// Its arguments as the help shows them: `<file> [style]`.
    pub args: String,
    pub about: String,
}

/// A resource to complete after `@`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceHint {
    /// `server:address`; of a template the part before its first variable.
    pub word: String,
    /// What the list shows: `server:address`, of a template with its variables.
    pub label: String,
    pub about: String,
    /// A template: the user types the rest of the address.
    pub unfinished: bool,
}

/// What a server answered to a prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptText {
    /// The text for the model, marked as the server's.
    pub text: String,
    /// The first line of what the server wrote, for the transcript.
    pub first_line: String,
    pub warnings: Vec<String>,
}

/// The resources a message names.
#[derive(Debug, Default, PartialEq)]
pub struct Attached {
    /// Goes behind the message; empty: it names none.
    pub text: String,
    /// What the user is told: [`Event::Notice`] for each resource, [`Event::Warning`] for one that
    /// was not read.
    pub events: Vec<Event>,
}

#[async_trait]
pub trait ServerOffers: std::fmt::Debug + Send + Sync {
    /// The prompts offered now, in the order of the servers.
    fn prompts(&self) -> Vec<PromptCommand>;

    /// The resources and the templates offered now, in the order of the servers.
    fn resources(&self) -> Vec<ResourceHint>;

    /// `name` (`server:prompt`) may be a prompt that [`Self::prompts`] does not have yet: the server is
    /// still sending its list. [`Self::prompt`] waits for it.
    fn may_have_prompt(&self, _name: &str) -> bool {
        false
    }

    /// Asks the server for the prompt of `/server:prompt args`. The error is a text for the user.
    async fn prompt(&self, call: &Invocation) -> Result<PromptText, String>;

    /// Reads the resources that `@server:address` words of `text`, which the user typed, name; each
    /// within `max_chars` characters.
    async fn attach(&self, text: &str, max_chars: usize) -> Attached;
}
