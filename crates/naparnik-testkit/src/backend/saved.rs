//! Scripted answers to `get_conversation`: the messages the server has saved.

use naparnik_api::{ApiError, ConversationMessage};

use super::{Expected, ScriptedBackend};

impl ScriptedBackend {
    /// The next call is `get_conversation`; `Ok`: the conversation exists, no message is in it.
    pub fn expect_get_conversation(&self, answer: Result<(), ApiError>) -> &Self {
        self.push(Expected::Get(answer.map(|()| Vec::new())))
    }

    /// The next call is `get_conversation`; it answers with these saved messages.
    pub fn expect_saved(&self, messages: Vec<ConversationMessage>) -> &Self {
        self.push(Expected::Get(Ok(messages)))
    }
}
