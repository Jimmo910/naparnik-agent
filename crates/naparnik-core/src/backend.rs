//! The engine talks to the server through [`Backend`], so tests can script it.

use async_trait::async_trait;
#[doc(hidden)]
pub use naparnik_api::workspace_ring_provider;
use naparnik_api::{
    ApiError, Budget, Client, CompactStatus, ContextTokens, ConversationMessage,
    ConversationParams, EventStream, OutgoingMessage,
};

/// What the engine needs from the Naparnik API.
#[async_trait]
pub trait Backend: Send + Sync {
    /// The same client and key as the conversation. A backend without file support
    /// can still process ordinary messages.
    fn attachment_client(&self) -> Option<Client> {
        None
    }

    /// Creates a conversation; returns its uuid.
    async fn create_conversation(&self, params: &ConversationParams) -> Result<String, ApiError>;

    /// Sends one message; HTTP errors come from the call, the rest from the stream.
    async fn send(
        &self,
        conversation: &str,
        message: &OutgoingMessage,
    ) -> Result<EventStream, ApiError>;

    async fn budget(&self) -> Result<Budget, ApiError>;

    async fn compact(
        &self,
        conversation: &str,
        instruction: &str,
    ) -> Result<CompactStatus, ApiError>;

    /// Latest branch. A 404 here says nothing about whether the conversation exists.
    async fn context_tokens(&self, conversation: &str) -> Result<Option<ContextTokens>, ApiError>;

    async fn delete_conversation(&self, conversation: &str) -> Result<(), ApiError>;

    /// `PUT /conversations/{uuid}/title`. The default is for test doubles, which keep none.
    async fn set_title(&self, _conversation: &str, _title: &str) -> Result<(), ApiError> {
        Ok(())
    }

    /// `GET /conversations/{uuid}`: the saved messages, a flat list of the whole tree (a cut answer
    /// is looked for there; a resume only checks that the conversation exists). A deleted one
    /// answers 404 ([`naparnik_api::ErrorKind::NotFound`]).
    async fn get_conversation(
        &self,
        conversation: &str,
    ) -> Result<Vec<ConversationMessage>, ApiError>;
}

#[async_trait]
impl Backend for Client {
    fn attachment_client(&self) -> Option<Client> {
        Some(self.clone())
    }

    async fn create_conversation(&self, params: &ConversationParams) -> Result<String, ApiError> {
        Ok(Client::create_conversation(self, params).await?.uuid)
    }

    async fn send(
        &self,
        conversation: &str,
        message: &OutgoingMessage,
    ) -> Result<EventStream, ApiError> {
        self.send_message(conversation, message).await
    }

    async fn budget(&self) -> Result<Budget, ApiError> {
        Client::budget(self).await
    }

    async fn compact(
        &self,
        conversation: &str,
        instruction: &str,
    ) -> Result<CompactStatus, ApiError> {
        Client::compact(self, conversation, instruction).await
    }

    async fn context_tokens(&self, conversation: &str) -> Result<Option<ContextTokens>, ApiError> {
        match Client::context_tokens(self, conversation, None).await {
            Err(e) if e.status() == Some(404) => Ok(None),
            result => result.map(Some),
        }
    }

    async fn delete_conversation(&self, conversation: &str) -> Result<(), ApiError> {
        Client::delete_conversation(self, conversation).await
    }

    async fn set_title(&self, conversation: &str, title: &str) -> Result<(), ApiError> {
        Client::set_title(self, conversation, title).await
    }

    async fn get_conversation(
        &self,
        conversation: &str,
    ) -> Result<Vec<ConversationMessage>, ApiError> {
        Ok(Client::get_conversation(self, conversation).await?.messages)
    }
}
