//! Scripted answers to `get_conversation`: the messages the server has saved.

use naparnik_api::{ApiError, ConversationMessage};

use super::{Expected, ScriptedBackend};

/// The answer to one `get_conversation`; `None`: it never comes.
#[derive(Debug)]
pub(super) struct Saved(Option<Result<Vec<ConversationMessage>, ApiError>>);

impl Saved {
    pub(super) async fn answer(self) -> Result<Vec<ConversationMessage>, ApiError> {
        match self.0 {
            Some(answer) => answer,
            None => std::future::pending().await,
        }
    }
}

impl ScriptedBackend {
    /// The next call is `get_conversation`; `Ok`: the conversation exists, no message is in it.
    pub fn expect_get_conversation(&self, answer: Result<(), ApiError>) -> &Self {
        let saved = answer.map(|()| Vec::new());
        self.push(Expected::Get(Saved(Some(saved))))
    }

    /// The next call is `get_conversation`; it answers with these saved messages.
    pub fn expect_saved(&self, messages: Vec<ConversationMessage>) -> &Self {
        self.push(Expected::Get(Saved(Some(Ok(messages)))))
    }

    /// The next call is `get_conversation`; it waits until it is dropped (for interrupt tests).
    pub fn expect_get_that_hangs(&self) -> &Self {
        self.push(Expected::Get(Saved(None)))
    }
}
