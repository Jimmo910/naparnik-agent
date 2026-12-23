//! The user's messages for a running turn ([`crate::queue`]).

use naparnik_api::{OutgoingMessage, ToolContent, ToolStatus};

use super::{State, Stop};
use crate::model_text;
use crate::protocol::Event;
use crate::queue::{self, MessageQueue};

#[derive(Debug, Default)]
pub(super) struct Steer {
    pub(super) queue: MessageQueue,
    /// Taken from the queue, not yet accepted by the server.
    taken: Vec<String>,
}

impl Steer {
    /// The turn ended before the server took these: they are the user's again.
    pub(super) fn put_back(&mut self) {
        self.queue.put_back(std::mem::take(&mut self.taken));
    }
}

impl State {
    /// Answers the calls of the message `parent` and brings the model the messages that wait.
    /// The only place that decides how a message gets into a running turn: the results are stored
    /// without an answer (`no_generate`), and the messages follow as an ordinary user message under
    /// them, which the model answers (`docs/NAPARNIK_API.md` §5, "Сообщение посреди хода").
    ///
    /// An `accepted` server call runs only in the stream that goes on with the answer, so with one
    /// among the results the messages wait for the next round.
    pub(super) async fn answer_calls(
        &mut self,
        conversation: &str,
        parent: String,
        results: Vec<ToolContent>,
    ) -> Result<(), Stop> {
        let accepted = results.iter().any(|r| r.status == ToolStatus::Accepted);
        let message = OutgoingMessage::tool_results(parent, results);
        if !accepted && !self.closing {
            self.steer.taken = self.steer.queue.take_messages();
        }
        if self.steer.taken.is_empty() {
            return self.exchange(conversation, message, true).await;
        }
        let input = queue::join(&self.steer.taken);
        self.exchange(conversation, message.without_generation(), true)
            .await?;
        self.send_user(conversation, &input, Some(model_text::STEER_NOTE))
            .await
    }

    /// Sends the user's `input`, with the preamble and the notes that are due and `note` in front and
    /// what the hooks add behind, and reads the answer.
    pub(super) async fn send_user(
        &mut self,
        conversation: &str,
        input: &str,
        note: Option<&str>,
    ) -> Result<(), Stop> {
        let added = self.message_hooks(input).await?;
        self.send_hooked(conversation, input, note, &added).await
    }

    /// [`Self::send_user`] after the hooks: `added` is what they add.
    pub(super) async fn send_hooked(
        &mut self,
        conversation: &str,
        input: &str,
        note: Option<&str>,
        added: &str,
    ) -> Result<(), Stop> {
        let preamble = self.prefix(input);
        let parts: Vec<&str> = preamble.as_deref().into_iter().chain(note).collect();
        let before = (!parts.is_empty()).then(|| parts.join("\n\n"));
        let content = self.compose(before.as_deref(), input) + added;
        let registry = self.tools.clone();
        let tools = self.race(registry.current_tools()).await?;
        let message = OutgoingMessage::user(self.leaf.clone(), content, tools);
        self.exchange(conversation, message, true).await
    }

    /// The server took a user message: with it, the ones from the queue.
    pub(super) fn steered(&mut self) {
        for text in std::mem::take(&mut self.steer.taken) {
            self.emit(Event::UserMessage { text });
        }
    }
}
