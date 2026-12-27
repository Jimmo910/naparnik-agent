//! `/btw` ([`Op::Btw`](crate::protocol::Op::Btw)): a question on a branch of its own under the leaf
//! of the conversation. The leaf stays where it is, so the next message does not know the question
//! (`docs/NAPARNIK_API.md` §9, "Ветки"). The front end sees a turn; its events do not go to the
//! journal, and the hooks are not run. No tool is offered; a call the model makes anyway (a server
//! tool) is not answered: its branch ends there.

mod text;

use std::sync::Arc;

use futures_util::StreamExt;
use naparnik_api::{ApiError, OutgoingMessage, StreamEvent};

use super::{Gate, State, Stop, diagnostics::send_with_retry};
use crate::model_text;
use crate::preamble::compose_user_message;
use crate::protocol::Event;

impl State {
    pub(super) async fn btw(&mut self, question: &str) {
        self.show(Event::TurnStarted);
        let end = match self.side_answer(question).await {
            Ok(()) => Event::TurnCompleted {
                last_message_uuid: self.leaf.clone(),
                denied_calls: 0,
                executed_calls: 0,
                stopped_by_user: false,
            },
            Err(Stop::Interrupted | Stop::Declined(_)) => Event::TurnInterrupted,
            Err(Stop::Api(e)) => Event::Error {
                kind: e.kind(),
                message: e.to_string(),
            },
        };
        self.show(end);
    }

    /// An event for the front end only.
    fn show(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn show_warning(&self, message: &str) {
        self.show(Event::Warning {
            message: message.to_owned(),
        });
    }

    async fn side_answer(&mut self, question: &str) -> Result<(), Stop> {
        let (Some(conversation), Some(leaf)) = (self.conversation.clone(), self.leaf.clone())
        else {
            self.show_warning(text::NOTHING_YET);
            return Ok(());
        };
        // The server would close the calls of the leaf itself: a change of the conversation.
        if self.pending.is_some() {
            self.show_warning(text::CALLS_PENDING);
            return Ok(());
        }
        match self.budget_gate().await? {
            Gate::Go => {}
            Gate::Declined => return Err(Stop::Interrupted),
            Gate::Refused(message) => {
                self.show_warning(&message);
                return Err(Stop::Interrupted);
            }
        }
        let typed = self.steer.typed_in(question);
        let attached = self.read_attached(&typed).await?;
        for event in attached.events {
            self.show(event);
        }
        // The side branch needs the same warning, but cannot consume it for the main branch.
        let note = super::gone::model_text::note(&self.steer.refused);
        let before = compose_user_message(note.as_deref(), model_text::BTW_NOTE, None);
        let content = self.compose(Some(&before), question) + &attached.text;
        let message = OutgoingMessage::user(Some(leaf), content, Vec::new());
        self.side_exchange(conversation, &message).await?;
        self.show(Event::Notice {
            message: text::NOT_KEPT.to_owned(),
        });
        let result = self.emit_budget().await;
        self.emit_status();
        result
    }

    /// Unlike [`State::exchange`] it changes nothing of the conversation's state.
    async fn side_exchange(
        &mut self,
        conversation: String,
        message: &OutgoingMessage,
    ) -> Result<(), Stop> {
        let send = send_with_retry(
            Arc::clone(&self.backend),
            Arc::clone(&self.config.sleep),
            conversation,
            message,
            |_| {},
        );
        let mut stream = self.race(send).await??;
        while let Some(item) = self.race(stream.next()).await? {
            match item {
                Ok(event) => self.side_event(event),
                Err(ApiError::Decode { message }) => self.show_warning(&message),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn side_event(&self, event: StreamEvent) {
        match event {
            StreamEvent::TextDelta { text, .. } => self.show(Event::TextDelta { text }),
            StreamEvent::ReasoningDelta { text, .. } => self.show(Event::ReasoningDelta { text }),
            StreamEvent::AssistantMessage(answer) => {
                let calls = !answer.tool_calls.is_empty();
                self.show(Event::AssistantMessage {
                    uuid: answer.uuid,
                    text: answer.text,
                    tool_calls: Vec::new(),
                    perhaps_cut: false,
                });
                if calls {
                    self.show_warning(text::NO_TOOLS);
                }
            }
            _ => {}
        }
    }
}
