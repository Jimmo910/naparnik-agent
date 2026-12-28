//! The turn without tools ([`crate::protocol::Op::Conclude`]): an agent asked to finish answers
//! with what it has. Also the closing of calls that get no answer.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use naparnik_api::{
    ApiError, OutgoingContent, OutgoingMessage, TimeoutKind, ToolCall, ToolContent, ToolStatus,
};

use super::{State, Stop, TurnStats, server_summary};
use crate::model_text;
use crate::preamble::compose_user_message;
use crate::protocol::{CallStatus, Event, Op, ToolKind};
use crate::refusal::Note;
use crate::tool::{ToolOutcome, ToolOutput, belongs_to_mcp};

/// Rounds of refused calls before the turn is stopped like at the round limit.
const CLOSING_ROUNDS: u32 = 2;

/// Operations received during closing keep their place ahead of the channel.
/// The ordinary consumer records each one when it handles it.
pub(super) struct Ops {
    channel: tokio::sync::mpsc::UnboundedReceiver<Op>,
    pending: VecDeque<Op>,
}

impl Ops {
    pub(super) fn new(channel: tokio::sync::mpsc::UnboundedReceiver<Op>) -> Self {
        Self {
            channel,
            pending: VecDeque::new(),
        }
    }

    pub(super) async fn recv(&mut self) -> Option<Op> {
        match self.pending.pop_front() {
            Some(op) => Some(op),
            None => self.channel.recv().await,
        }
    }
}

/// The futures of one answer share this state so a queued call is marked only
/// when first polled, even in a batch.
#[derive(Clone, Default)]
pub(super) struct Started(Arc<Mutex<Calls>>);

#[derive(Default)]
struct Calls {
    /// The engine just served operations and committed the batch for dispatch.
    dispatching: bool,
    /// Calls whose execution or approval send actually began.
    ids: HashSet<String>,
    /// Completed tools whose after_tool hooks have yet to return.
    in_hooks: HashMap<String, ToolOutput>,
}

impl Started {
    pub(super) fn dispatch(&self) {
        self.calls().dispatching = true;
    }

    pub(super) fn take_dispatch(&self) -> bool {
        std::mem::take(&mut self.calls().dispatching)
    }

    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn clear(&self) {
        *self.calls() = Calls::default();
    }

    pub(super) fn record(&self, id: &str) {
        self.calls().ids.insert(id.to_owned());
    }

    pub(super) fn outcome_in_hook(&self, id: &str) -> Option<ToolOutcome> {
        self.calls().in_hooks.get(id).map(|output| output.status)
    }

    /// Dropping the hook leaves the original result for the closing message.
    /// Inline skill calls have no id and no pending message.
    pub(super) async fn during_hook<F: Future>(
        &self,
        id: Option<&str>,
        output: &ToolOutput,
        hook: F,
    ) -> F::Output {
        let Some(id) = id else {
            return hook.await;
        };
        self.calls().in_hooks.insert(id.to_owned(), output.clone());
        let answer = hook.await;
        self.calls().in_hooks.remove(id);
        answer
    }

    pub(super) async fn sending<F: Future>(self, message: &OutgoingMessage, send: F) -> F::Output {
        if let OutgoingContent::ToolResults(results) = &message.content {
            for result in results {
                if result.status == ToolStatus::Accepted {
                    self.record(&result.tool_call_id);
                }
            }
        }
        send.await
    }
}

/// One deadline for sending the results, any retry and the entire response stream.
/// Outside an interrupt, allow two Retry-After pauses of up to 30 s each.
fn close_timeout(note: Note) -> Duration {
    match note {
        Note::Interrupted => Duration::from_secs(10),
        _ => Duration::from_secs(90),
    }
}

impl State {
    /// The answer is complete, but the user can still stop the next automatic turn.
    pub(super) async fn complete_turn(&mut self, stats: &TurnStats, interrupted: bool) {
        let interrupted = interrupted || self.emit_budget().await.is_err();
        self.emit_status();
        if interrupted {
            self.emit(Event::TurnInterrupted);
        } else {
            self.emit(Event::TurnCompleted {
                last_message_uuid: self.leaf.clone(),
                denied_calls: stats.denied,
                executed_calls: stats.executed,
                stopped_by_user: stats.stopped,
            });
        }
    }

    /// Save mode changes and forward late tool results while the closing request runs.
    /// All other operations wait for the request to finish.
    pub(super) async fn while_closing<F: Future>(&mut self, request: F) -> F::Output {
        let mut request = std::pin::pin!(request);
        loop {
            tokio::select! {
                Some(op) = self.ops.channel.recv() => {
                    if matches!(op, Op::SetMode { .. }) {
                        self.on_op_in_turn(Some(op));
                    } else {
                        self.ops.pending.push_back(op);
                    }
                }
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
            let kind = if belongs_to_mcp(&call.name)
                || self.tools.get(&call.name).is_some()
                || self.offered.get(&call.name).is_some()
            {
                ToolKind::Client
            } else {
                ToolKind::Server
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

    fn closing_note(&mut self, id: &str, note: Note) -> Note {
        let note = self.host.closing_note(id, note);
        if note == Note::Interrupted {
            if !self.started.calls().ids.contains(id) {
                return Note::NotStarted;
            }
            self.mark_uncertain(id);
        }
        note
    }

    pub(super) fn finish_interrupted_hooks(&mut self, stats: &mut TurnStats) {
        let outputs = std::mem::take(&mut self.started.calls().in_hooks);
        for (id, output) in outputs {
            self.finish_run(&id, output, stats);
        }
    }

    fn mark_uncertain(&mut self, id: &str) {
        if let Some(pending) = &mut self.pending {
            pending.uncertain.insert(id.to_owned());
        }
    }

    /// Keep the original approval in the journal. A failed send may already have
    /// reached the service, so neither repeat it nor record a definite refusal.
    fn uncertain_approval(&mut self, id: &str) -> ToolContent {
        self.mark_uncertain(id);
        ToolContent {
            tool_call_id: id.to_owned(),
            status: ToolStatus::Rejected,
            content: Some(model_text::UNKNOWN_CALL.to_owned()),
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
                Some(_) if note == Note::NewInput => self.uncertain_approval(&call.id),
                _ => {
                    let note = self.closing_note(&call.id, note);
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
        sent: &mut super::recover::Sent,
        note: Note,
    ) -> Result<(), Stop> {
        let closing = self.send_and_read(conversation, sent, false);
        match tokio::time::timeout(close_timeout(note), closing).await {
            Ok(result) => result,
            Err(_) => {
                // Only a send still waiting for headers leaves these results pending.
                // The service may already have them, just as on resume.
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
