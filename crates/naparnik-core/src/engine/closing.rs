//! The turn without tools ([`crate::protocol::Op::Conclude`]): an agent asked to finish answers
//! with what it has. Also the closing of calls that get no answer.

use std::time::Duration;

use naparnik_api::{ApiError, OutgoingMessage, TimeoutKind, ToolCall, ToolContent, ToolStatus};

use super::{State, Stop, TurnStats, server_summary};
use crate::model_text;
use crate::preamble::compose_user_message;
use crate::protocol::{CallStatus, Event, ToolKind};
use crate::refusal::Note;

/// Rounds of refused calls before the turn is stopped like at the round limit.
const CLOSING_ROUNDS: u32 = 2;

/// One deadline for sending the results, any retry and the entire response stream.
/// Outside an interrupt, allow two Retry-After pauses of up to 30 s each.
fn close_timeout(note: Note) -> Duration {
    match note {
        Note::Interrupted => Duration::from_secs(10),
        _ => Duration::from_secs(90),
    }
}

impl State {
    /// Keep the closing request uninterruptible, but still forward the result of a tool
    /// that outlived its turn. The front end can leave before the network deadline.
    pub(super) async fn while_closing<F: Future>(&mut self, request: F) -> F::Output {
        let mut request = std::pin::pin!(request);
        loop {
            tokio::select! {
                Some(event) = self.tool_events.recv() => self.on_tool_event(event),
                result = &mut request => return result,
            }
        }
    }

    pub(super) async fn conclude(&mut self, text: String) {
        self.closing = true;
        self.turn(text).await;
        self.closing = false;
    }

    /// The round limit of this turn.
    pub(super) fn max_rounds(&self) -> u32 {
        if self.closing {
            CLOSING_ROUNDS
        } else {
            self.config.max_rounds_per_turn
        }
    }

    /// The text sent for `input`. The words of [`Op::Conclude`](crate::protocol::Op::Conclude) are
    /// the program's: their language says nothing about the one to reply in. In front of the text the
    /// background commands that ended ([`crate::background`]).
    pub(super) fn compose(&self, preamble: Option<&str>, input: &str) -> String {
        let ended = self.config.background.notes_for_message();
        let before: Vec<&str> = preamble.into_iter().chain(ended.as_deref()).collect();
        let before = (!before.is_empty()).then(|| before.join("\n\n"));
        if self.closing {
            compose_user_message(before.as_deref(), input, None)
        } else {
            let before = model_text::with_user_commands(before.as_deref(), &self.user_context);
            let known = self.known_language();
            self.config
                .preamble
                .compose(before.as_deref(), input, known)
        }
    }

    /// The language the user writes in; Russian when a command is the first message of the
    /// conversation, unknown after a resume until the user writes.
    pub(super) fn known_language(&self) -> Option<&'static str> {
        let first = || self.leaf.is_none().then_some(model_text::LANGUAGE_RUSSIAN);
        self.host.language.or_else(first)
    }

    /// Refuses every call, server tools included, without a question.
    pub(super) fn refuse_calls(&mut self, calls: &[ToolCall], stats: &mut TurnStats) {
        for call in calls {
            let kind = match self.tools.get(&call.name) {
                Some(_) => ToolKind::Client,
                None => ToolKind::Server,
            };
            self.emit(Event::ToolCallStarted {
                call_id: call.id.clone(),
                name: call.name.clone(),
                summary: server_summary(call),
                kind,
            });
            self.reject(&call.id, Note::Finishing.texts(), stats);
        }
    }

    /// Answers the pending calls with `no_generate: true`: results already computed (in this
    /// turn or in an earlier one whose send failed) are kept, the rest are `rejected` with
    /// `comment`. The answers stay in [`State::partial`], so a failed send loses none of them.
    /// Not interruptible.
    pub(super) async fn close_pending(&mut self, note: Note) -> Result<(), Stop> {
        let (Some(conversation), Some(pending)) = (self.conversation.clone(), self.pending.clone())
        else {
            return Ok(());
        };
        let mut results = Vec::with_capacity(pending.calls.len());
        for call in &pending.calls {
            let done = self
                .partial
                .get(&call.id)
                .or_else(|| pending.done.get(&call.id))
                .cloned();
            // A server call must not run on a closed branch: `accepted` becomes `rejected`.
            let content = match done {
                Some(done) if done.status != ToolStatus::Accepted => done,
                _ => {
                    let note = self.host.closing_note(&call.id, note);
                    self.emit(Event::ToolCallFinished {
                        call_id: call.id.clone(),
                        status: CallStatus::Rejected,
                        output_preview: note.screen().to_owned(),
                        missing: false,
                    });
                    ToolContent {
                        tool_call_id: call.id.clone(),
                        status: ToolStatus::Rejected,
                        content: Some(note.model().to_owned()),
                    }
                }
            };
            self.partial.insert(call.id.clone(), content.clone());
            results.push(content);
        }
        let message = OutgoingMessage::tool_results(pending.parent, results).without_generation();
        self.exchange(&conversation, message, Some(note)).await
    }

    /// The engine cannot take another interrupt while closing calls.
    pub(super) async fn send_closing(
        &mut self,
        conversation: &str,
        message: OutgoingMessage,
        note: Note,
    ) -> Result<(), Stop> {
        let closing = self.send_and_read(conversation, message, false);
        match tokio::time::timeout(close_timeout(note), closing).await {
            Ok(result) => result,
            Err(_) => {
                // As on resume, the service may have accepted the results even though we
                // missed the headers. A refusal of the retry can mean "already closed".
                if let Some(pending) = &mut self.pending {
                    pending.restored = true;
                }
                Err(Stop::Api(ApiError::Timeout {
                    kind: TimeoutKind::Request,
                }))
            }
        }
    }
}
