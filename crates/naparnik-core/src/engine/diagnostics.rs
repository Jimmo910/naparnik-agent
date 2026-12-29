//! What the service reports about a message it stored ([`Diagnostics`]): every report goes to the
//! journal, two kinds are also a warning for the user, each once per turn. The state of the
//! conversation does not depend on it: the next message goes where it would go anyway.
//!
//! One report is expected and gives no warning: the first message after an answer the user stopped
//! went behind what the service kept of that very answer. That is so when the service names the
//! uuid it announced for the answer. The report has only the beginnings of the uuids
//! ([`is_named`]). For any other uuid the conversation is looked at once: only an
//! answer of the model right under our message is the stopped one. The answer to a `/btw` or to a
//! message of a fork or of another client stands under a message of its own. When the turn was
//! stopped while the service ran a server tool, the tail is the result of that call, right under the
//! message with the call. In doubt the user is warned, and so when the next answer is stopped too or
//! fails: nothing more is asked of the service then. An answer that the network has cut counts as
//! stopped if it could not be taken from the conversation ([`super::recover`]), and so does one that
//! had begun and ended with an error of the service.

mod text;

use std::mem::replace;
use std::sync::Arc;

use naparnik_api::{
    ApiError, ConversationMessage, Diagnostics, ErrorKind, EventStream, OutgoingMessage, SleepFn,
    ToolCall,
};

use super::recover::Sent;
use super::{BUDGET_TIMEOUT, CONFLICT_RETRY_DELAY, Pending, State, Stop};
use crate::backend::Backend;
use crate::refusal::Note;
use crate::session::StoppedAt;

/// A report names a message by the first characters of its uuid, so many of them.
const SHORT_UUID: usize = 8;

/// The caller may drop the future on Esc. Mark a POST only when polled.
/// A 4xx refusal clears the mark. A 5xx can follow a stored message.
pub(super) async fn send_with_retry(
    backend: Arc<dyn Backend>,
    sleep: SleepFn,
    conversation: String,
    message: &OutgoingMessage,
    mut posting: impl FnMut(bool),
) -> Result<EventStream, ApiError> {
    let mut retry = true;
    loop {
        posting(true);
        let result = backend.send(&conversation, message).await;
        if let Err(error) = &result {
            if matches!(error.status(), Some(400..=499)) {
                posting(false);
            }
            if retry && error.kind() == ErrorKind::Conflict {
                retry = false;
                sleep(CONFLICT_RETRY_DELAY).await;
                continue;
            }
        }
        return result;
    }
}

/// Whether `named`, an `anchor` or a `branch_tail`, is the message `uuid`: its beginning or all of
/// it. A value shorter than the service sends names nothing.
fn is_named(uuid: &str, named: &str) -> bool {
    named.len() >= SHORT_UUID && uuid.starts_with(named)
}

/// The warnings given in this turn, and the calls a report may name.
#[derive(Debug, Default)]
pub(super) struct Reported {
    reanchored: bool,
    ignored: bool,
    /// The calls answered or dropped last: a report on them comes when they are not pending any more.
    pub(super) calls: Vec<ToolCall>,
    /// The last answer was stopped or cut; forgotten after the next message has
    /// been answered.
    pub(super) stopped: Option<StoppedAt>,
    /// The message went behind this one, perhaps the stopped answer.
    unsure: Option<Moved>,
}

/// A message sent under `anchor` went behind `tail`.
#[derive(Debug)]
struct Moved {
    /// The whole uuid.
    anchor: String,
    /// As the service names it ([`is_named`]).
    tail: String,
    /// The server calls of the anchor that were running when the turn was stopped.
    accepted: Vec<String>,
}

impl Moved {
    /// The tail is what the service kept of the stopped turn: an answer of the model to the anchor
    /// or the result of a server call accepted in it.
    fn behind_stopped(&self, saved: &[ConversationMessage]) -> bool {
        saved.iter().any(|m| {
            is_named(&m.uuid, &self.tail)
                && m.parent_uuid.as_ref() == Some(&self.anchor)
                && (m.role == "assistant" || self.is_accepted_result(m))
        })
    }

    fn is_accepted_result(&self, message: &ConversationMessage) -> bool {
        message.role == "tool"
            && message
                .structured()
                .and_then(|content| content.tool_call_id)
                .is_some_and(|id| self.accepted.contains(&id))
    }
}

impl Reported {
    pub(super) fn new_turn(&mut self) {
        self.reanchored = false;
        self.ignored = false;
    }

    pub(super) fn closed(&mut self, pending: Option<Pending>) {
        if let Some(pending) = pending {
            self.calls = pending.calls;
        }
    }

    /// Whether a moved message is certainly not behind the stopped answer. If it may be, that is
    /// left in [`Self::unsure`].
    fn is_foreign(&mut self, report: &Diagnostics) -> bool {
        let Some(stopped) = &self.stopped else {
            return true;
        };
        let (Some(leaf), Some(anchor), Some(tail)) =
            (&stopped.leaf, &report.anchor, &report.branch_tail)
        else {
            return true;
        };
        if !is_named(leaf, anchor) {
            return true;
        }
        let answer = stopped.answer.as_ref();
        if !answer.is_some_and(|answer| is_named(answer, tail)) {
            self.unsure = Some(Moved {
                anchor: leaf.clone(),
                tail: tail.clone(),
                accepted: stopped.accepted.clone(),
            });
        }
        false
    }

    /// The names of the tools the calls `ids` are of, without repeats; `None` when a call is not
    /// known.
    fn names(&self, ids: &[String]) -> Option<Vec<&str>> {
        let mut names = Vec::new();
        for id in ids {
            let call = self.calls.iter().find(|call| &call.id == id)?;
            if !names.contains(&call.name.as_str()) {
                names.push(call.name.as_str());
            }
        }
        Some(names)
    }
}

impl State {
    pub(super) fn on_diagnostics(&mut self, diagnostics: &Diagnostics) {
        self.journal_write(|sink| sink.diagnostics(diagnostics));
        if diagnostics.reanchored && self.reported.is_foreign(diagnostics) {
            self.warn_moved();
        }
        let ignored = &diagnostics.ignored_tool_call_ids;
        if !ignored.is_empty() && !replace(&mut self.reported.ignored, true) {
            let names = self.reported.names(ignored);
            self.warn(text::calls_ignored(ignored.len(), names.as_deref()));
        }
    }

    fn warn_moved(&mut self) {
        if !replace(&mut self.reported.reanchored, true) {
            self.warn(text::REANCHORED.to_owned());
        }
    }

    /// [`State::send_and_read`], and what is still to be found out about the place of the message.
    /// That waits for the end of the answer, so that it does not hold the answer up.
    pub(super) async fn exchange(
        &mut self,
        conversation: &str,
        mut message: OutgoingMessage,
        closing: Option<Note>,
    ) -> Result<(), Stop> {
        if !super::results::limit_batch(&mut message, self.pending.as_ref()) {
            self.config.read_tracker.clear();
            // No delivery at all. Offer nested rules again on the next touch.
            if let Some(rules) = &self.config.rules
                && self
                    .pending
                    .as_ref()
                    .is_some_and(|p| !p.rules_from.is_empty())
            {
                rules.unconfirmed();
            }
            // Like a permanent refusal, keep the note for the next question.
            self.commit_results();
            self.sync_state();
            self.warn(text::BATCH_TOO_LARGE.to_owned());
            return Ok(());
        }
        // Keep the confirmations even if the closing deadline drops the stream.
        let mut sent = Sent::new(message);
        let result = match closing {
            Some(note) => self.send_closing(conversation, &mut sent, note).await,
            None => self.deliver(conversation, &mut sent).await,
        };
        self.finish_delivery(&sent);
        let unsure = self.reported.unsure.take();
        if result.is_ok() {
            self.reported.stopped = None;
        }
        match unsure {
            // Not when calls are closed: they stand under an answer, never under a message that
            // could have one.
            Some(moved) if result.is_ok() && closing.is_none() => {
                self.look_behind(conversation, &moved).await
            }
            Some(_) => {
                self.warn_moved();
                result
            }
            None => result,
        }
    }

    /// Warns unless the conversation on the server shows that the message went behind what is left
    /// of the stopped turn. An interrupt stops the turn even if the answer has no calls.
    async fn look_behind(&mut self, conversation: &str, moved: &Moved) -> Result<(), Stop> {
        let backend = Arc::clone(&self.backend);
        let conversation = conversation.to_owned();
        let saved = async move { backend.get_conversation(&conversation).await };
        let saved = self.race(tokio::time::timeout(BUDGET_TIMEOUT, saved)).await;
        let expected = matches!(&saved, Ok(Ok(Ok(saved))) if moved.behind_stopped(saved));
        if !expected {
            self.warn_moved();
        }
        saved.map(|_| ())
    }

    /// [`State::race`] for a part of the answer to `sent`. When it is stopped, the text shown so far
    /// goes to the journal: no message with it will come.
    pub(super) async fn race_answer<F: Future>(
        &mut self,
        part: F,
        sent: &Sent,
    ) -> Result<F::Output, Stop> {
        let mut part = std::pin::pin!(part);
        // Start the committed send in the same step as the final policy decision.
        if self.started.take_dispatch() && sent.accepts_calls() {
            use std::task::Poll;
            let first = std::future::poll_fn(|cx| Poll::Ready(part.as_mut().poll(cx))).await;
            if let Poll::Ready(output) = first {
                return Ok(output);
            }
        }
        let part = self.race(part).await;
        if part.is_err() {
            self.remember_stop(sent);
        }
        part
    }

    /// The answer to `sent` ends here for the program, unfinished; the service may keep a part of it.
    pub(super) fn remember_stop(&mut self, sent: &Sent) {
        let place = StoppedAt {
            leaf: self.leaf.clone(),
            answer: sent.begun().cloned(),
            accepted: sent.accepted_under(self.leaf.as_ref()),
        };
        self.journal_write(|sink| sink.cut_answer(sent.shown(), &place));
        self.reported.stopped = Some(place);
    }
}
