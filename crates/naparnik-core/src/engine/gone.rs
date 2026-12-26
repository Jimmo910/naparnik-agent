//! The start of a turn, and what happens when the service does not have the conversation any more
//! (404: deleted in another client or by a cleaning). The user's message goes to a new
//! conversation, once. Results of tool calls cannot go there, the calls they answer are not in it:
//! the turn ends, and the next message starts the new conversation.

mod model_text;
mod text;

use std::sync::Arc;

use naparnik_api::{ApiError, ErrorKind, ToolStatus};

use super::{State, Stop};
use crate::protocol::{Event, Op};
use crate::refusal::Note;
use crate::text::restored_calls_dropped;

/// The answer to a request of a conversation says that there is no such conversation.
pub(super) fn is_gone(error: &ApiError) -> bool {
    error.status() == Some(404) && error.kind() == ErrorKind::NotFound
}

/// A validation refusal can mean the calls are already closed. Retrying the same body
/// cannot fix it. A busy server, missing conversation or access refusal is different.
fn already_closed(error: &ApiError) -> bool {
    matches!(
        (error.status(), error.kind()),
        (Some(400 | 422), ErrorKind::Validation) | (Some(400), ErrorKind::Other)
    )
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
                Err(Stop::Api(e)) if already_closed(&e) => self.drop_refused_calls(&e),
                other => other?,
            }
        }
        if self.compact_due(self.config.compact.auto_threshold.get()) {
            self.auto_compact(&conversation).await?;
        }
        Ok(conversation)
    }

    /// The service will mark unanswered calls ignored. Tell the model which ones had
    /// results, even if the question itself has to be sent again later.
    fn drop_refused_calls(&mut self, error: &ApiError) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let ran: Vec<_> = pending
            .calls
            .iter()
            .filter_map(|call| self.partial.get(&call.id))
            .filter(|r| {
                matches!(
                    r.status,
                    ToolStatus::Ok | ToolStatus::Error | ToolStatus::Timeout
                )
            })
            .map(|r| r.tool_call_id.as_str())
            .collect();
        if !ran.is_empty() {
            self.steer.refused = Some((pending.parent.clone(), model_text::ran(&ran.join(", "))));
        }
        let warning = if pending.restored {
            restored_calls_dropped(&error.to_string())
        } else {
            text::refused(&error.to_string())
        };
        self.reported.closed(Some(pending));
        self.partial.clear();
        self.warn(warning);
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
