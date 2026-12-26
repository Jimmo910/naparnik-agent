//! The start of a turn, and what happens when the service does not have the conversation any more
//! (404: deleted in another client or by a cleaning). The user's message goes to a new
//! conversation, once. Results of tool calls cannot go there, the calls they answer are not in it:
//! the turn ends, and the next message starts the new conversation.

mod text;

use std::sync::Arc;

use naparnik_api::{ApiError, ErrorKind};

use super::{State, Stop, already_closed};
use crate::protocol::{Event, Op};
use crate::refusal::Note;
use crate::text::restored_calls_dropped;

/// The answer to a request of a conversation says that there is no such conversation.
pub(super) fn is_gone(error: &ApiError) -> bool {
    error.status() == Some(404) && error.kind() == ErrorKind::NotFound
}

impl State {
    /// Sends the user's `input` that starts a turn and reads the answer; returns the conversation
    /// it went to.
    pub(super) async fn start_with(&mut self, input: &str) -> Result<String, Stop> {
        self.reported.new_turn();
        // A conversation is replaced once per message. The words of a concluding turn are the
        // program's and mean nothing in a new one.
        let mut replaceable = self.conversation.is_some() && !self.closing;
        let mut conversation = match self.ready_conversation().await {
            Err(Stop::Api(e)) if replaceable && is_gone(&e) => {
                replaceable = false;
                self.replace_conversation().await?
            }
            other => other?,
        };
        self.restore_dirs().await?;
        self.rewind_point(&conversation);
        let typed = self.steer.typed_in(input);
        let added = self.behind_message(input, &typed).await?;
        match self.send_hooked(&conversation, input, None, &added).await {
            Err(Stop::Api(e)) if replaceable && is_gone(&e) => {
                conversation = self.replace_conversation().await?;
                self.rewind_point(&conversation);
                self.send_hooked(&conversation, input, None, &added).await?;
            }
            other => other?,
        }
        Ok(conversation)
    }

    /// The conversation for the next message: a new one if there is none, otherwise with the
    /// pending calls closed and compacted when that is due.
    async fn ready_conversation(&mut self) -> Result<String, Stop> {
        let Some(conversation) = self.conversation.clone() else {
            return self.open_conversation().await;
        };
        if self.pending.is_some() {
            match self.close_pending(Note::NewInput).await {
                Err(Stop::Api(e))
                    if self.pending.as_ref().is_some_and(|p| p.restored) && already_closed(&e) =>
                {
                    self.reported.closed(self.pending.take());
                    self.partial.clear();
                    self.warn(restored_calls_dropped(&e.to_string()));
                }
                other => other?,
            }
        }
        if self.compact_due(self.config.compact.auto_threshold.get()) {
            self.auto_compact(&conversation).await?;
        }
        Ok(conversation)
    }

    async fn open_conversation(&mut self) -> Result<String, Stop> {
        let backend = Arc::clone(&self.backend);
        let params = self.conversation_params();
        let created = self
            .race(async move { backend.create_conversation(&params).await })
            .await??;
        self.config.resume = None;
        self.conversation = Some(created.clone());
        self.leaf = None;
        self.pending = None;
        self.emit(Event::ConversationStarted {
            conversation_uuid: created.clone(),
        });
        Ok(created)
    }

    async fn replace_conversation(&mut self) -> Result<String, Stop> {
        self.leave_conversation();
        self.warn(text::REPLACED.to_owned());
        self.open_conversation().await
    }

    /// As after `/new`, for the readers of the journal too. The results of the user's `!` commands
    /// stay: they wait for the message that is sent next.
    fn leave_conversation(&mut self) {
        let commands = std::mem::take(&mut self.user_context);
        self.forget_conversation();
        self.user_context = commands;
        self.partial.clear();
        self.record_op(&Op::NewConversation);
    }

    /// `result` of the rounds of tool calls: a conversation that was gone by then is left.
    pub(super) fn leave_if_gone(&mut self, result: Result<(), Stop>) -> Result<(), Stop> {
        if let Err(Stop::Api(e)) = &result
            && is_gone(e)
            && let Some(conversation_uuid) = self.conversation.clone()
        {
            self.leave_conversation();
            self.emit(Event::ResumeFailed {
                conversation_uuid,
                kind: e.kind(),
                message: text::LOST_IN_TURN.to_owned(),
            });
        }
        result
    }
}
