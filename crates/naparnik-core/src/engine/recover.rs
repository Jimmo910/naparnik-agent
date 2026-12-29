//! After a cut stream: the answer the service has saved although it did not arrive. The conversation
//! is kept on the server (`docs/NAPARNIK_API.md` §4), so before the turn ends with the error the
//! engine asks for it once unless the final packet already arrived. Even without a usable answer,
//! a unique echo confirms delivery. The place is remembered as after a stop by the user
//! ([`super::diagnostics`]): the service may put the next message behind what it has kept.
//!
//! The service saves an unfinished answer too, and nothing in it says so. An answer whose calls are
//! whole is gone on from. One of text alone may be cut: it is shown and the next message goes under
//! it, but the user is told so and the turn ends with the error, as an answer that nobody knows to be
//! whole must not count as done. Its event has the mark `perhaps_cut`, for the history.
//!
//! After an error of the service itself nothing is asked, but what has been shown of the answer is
//! kept and its place remembered too.

mod text;

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use naparnik_api::{
    ApiError, AttachmentRef, ConversationMessage, FinishReason, MessageAssembler, OutgoingContent,
    OutgoingMessage, Packet, Role, StreamEvent, ToolCallChunk, ToolContent, ToolStatus,
};

use super::{State, Stop};
use crate::protocol::Event;
use crate::session::UnconfirmedCall;

/// A message in flight and what has arrived of the answer to it.
pub(super) struct Sent {
    pub(super) message: OutgoingMessage,
    pub(super) committed: bool,
    saved_files: HashMap<String, Vec<AttachmentRef>>,
    /// Start of this batch in the branch's list of unconfirmed results.
    batch_start: Option<usize>,
    /// The last message that arrived whole in this stream: an echo, a result, an answer.
    arrived: Option<String>,
    /// The last message ended with an explicit stop or a request for tools.
    finished: bool,
    /// The text of the answer that has begun and is not finished: the user has seen it.
    shown: String,
    /// The uuid of that answer.
    begun: Option<String>,
}

impl Sent {
    pub(super) fn new(message: OutgoingMessage) -> Self {
        Self {
            message,
            committed: false,
            saved_files: HashMap::new(),
            batch_start: None,
            arrived: None,
            finished: false,
            shown: String::new(),
            begun: None,
        }
    }

    pub(super) fn accepts_calls(&self) -> bool {
        matches!(&self.message.content, OutgoingContent::ToolResults(results)
            if results.iter().any(|r| r.status == ToolStatus::Accepted))
    }

    pub(super) fn shown(&self) -> &str {
        &self.shown
    }

    pub(super) fn begun(&self) -> Option<&String> {
        self.begun.as_ref()
    }

    /// An answer has begun and is not finished.
    fn has_begun(&self) -> bool {
        self.begun.is_some() || !self.shown.is_empty()
    }

    /// The server calls this message accepted, if it was sent under `leaf` and nothing of the
    /// answer to it has arrived (`leaf` is still the message with the calls).
    pub(super) fn accepted_under(&self, leaf: Option<&String>) -> Vec<String> {
        match &self.message.content {
            OutgoingContent::ToolResults(results) if self.message.parent_uuid.as_ref() == leaf => {
                let accepted = results.iter().filter(|r| r.status == ToolStatus::Accepted);
                accepted.map(|r| r.tool_call_id.clone()).collect()
            }
            _ => Vec::new(),
        }
    }

    fn note_echo(&self, event: &StreamEvent, missing: &mut Vec<UnconfirmedCall>) {
        if let StreamEvent::Echo {
            tool_call_id: Some(id),
            status,
            ..
        } = event
            && status.as_deref() != Some("ignored")
            && let Some(start) = self.batch_start
            && let Some(index) = missing.iter().skip(start).position(|call| call.id == *id)
        {
            missing.remove(start + index);
        }
    }

    pub(super) fn note(&mut self, event: &StreamEvent, missing: &mut Vec<UnconfirmedCall>) {
        self.note_echo(event, missing);
        // Diagnostics describe the preceding packet. Any other event starts new work.
        if matches!(event, StreamEvent::Diagnostics(_)) {
            return;
        }
        self.finished = false;
        match event {
            StreamEvent::Echo { uuid, .. } | StreamEvent::ToolMessage { uuid, .. } => {
                self.arrived = Some(uuid.clone());
            }
            StreamEvent::AssistantMessage(answer) => {
                self.finished = matches!(
                    answer.finish_reason,
                    Some(FinishReason::Stop | FinishReason::ToolCalls)
                );
                self.arrived = Some(answer.uuid.clone());
                self.shown.clear();
                self.begun = None;
            }
            StreamEvent::AssistantStarted { uuid, .. } => self.begun = Some(uuid.clone()),
            StreamEvent::TextDelta { text, .. } => self.shown.push_str(text),
            _ => {}
        }
    }

    fn saved_attachments(&self, uuid: &str) -> &[AttachmentRef] {
        self.saved_files.get(uuid).map_or(&[], Vec::as_slice)
    }

    /// `saved` is the message we sent (or the first of the results we sent, or the result of the
    /// server tool we accepted): nothing of it has arrived, so only its place and content tell.
    fn is_saved_as(&self, saved: &ConversationMessage) -> bool {
        match &self.message.content {
            OutgoingContent::Text(text) => {
                saved.role == "user"
                    && saved.user_text() == Some(text.as_str())
                    && self.saved_attachments(&saved.uuid) == self.message.attachments()
            }
            OutgoingContent::ToolResults(results) => {
                is_result(saved) && results.iter().any(|sent| answers_same_call(saved, sent))
            }
        }
    }

    fn own<'a>(&self, saved: &'a [ConversationMessage]) -> Option<&'a ConversationMessage> {
        only(
            saved
                .iter()
                .filter(|m| m.parent_uuid == self.message.parent_uuid && self.is_saved_as(m)),
        )
    }

    /// Even an unusable answer can have a confirmed question or batch of results above it.
    fn echoes<'a>(&self, saved: &'a [ConversationMessage]) -> Option<Vec<&'a ConversationMessage>> {
        let mut echoes = Vec::new();
        let mut last = match &self.arrived {
            Some(uuid) => saved
                .iter()
                .find(|m| &m.uuid == uuid && self.is_saved_as(m))?,
            None => {
                let first = self.own(saved)?;
                echoes.push(first);
                first
            }
        };
        if let OutgoingContent::ToolResults(results) = &self.message.content {
            for _ in 1..results.len() {
                let below = saved
                    .iter()
                    .filter(|m| m.parent_uuid.as_ref() == Some(&last.uuid));
                let Some(next) = only(below).filter(|m| self.is_saved_as(m)) else {
                    break;
                };
                echoes.push(next);
                last = next;
            }
        }
        (!echoes.is_empty()).then_some(echoes)
    }

    /// The saved messages that did not arrive, down to the answer that ends the branch.
    /// Empty when that answer did arrive; `None` when there is none or anything is in doubt.
    fn missed<'a>(&self, saved: &'a [ConversationMessage]) -> Option<Vec<&'a ConversationMessage>> {
        let mut missed = Vec::new();
        let mut last = if let Some(uuid) = &self.arrived {
            // An echo from this POST identifies the message even if the service
            // moved it behind a stopped answer. Only own() needs a parent match.
            saved.iter().find(|m| &m.uuid == uuid)?
        } else {
            let own = self.own(saved)?;
            missed.push(own);
            own
        };
        // At most as many steps as messages: a damaged list may go round in circles.
        for _ in saved {
            let mut below = saved
                .iter()
                .filter(|m| m.parent_uuid.as_ref() == Some(&last.uuid))
                .peekable();
            if below.peek().is_none() {
                return is_answer(last).then_some(missed);
            }
            last = only(below).filter(|m| is_answer(m) || is_result(m))?;
            missed.push(last);
        }
        None
    }

    /// [`Sent::missed`] as the events the stream would have brought.
    fn missed_events(&self, saved: &[ConversationMessage]) -> Option<Vec<StreamEvent>> {
        let mut assembler = MessageAssembler::for_outgoing(&self.message);
        let missed = self.missed(saved).or_else(|| self.echoes(saved))?;
        Some(
            missed
                .into_iter()
                .flat_map(|m| {
                    let mut packet = finished_packet(m);
                    packet.attachments = self.saved_files.get(&m.uuid).cloned();
                    assembler.feed(&packet)
                })
                .collect(),
        )
    }
}

impl State {
    pub(super) fn finish_delivery(&mut self, sent: &Sent) {
        if let Some(start) = sent.batch_start
            && let Some(warning) = self.unconfirmed_warning(start)
        {
            self.forget_unconfirmed_reads();
            self.warn(warning);
        }
    }

    /// Consume the outgoing context once, when delivery is known.
    pub(super) fn commit_message(&mut self, sent: &mut Sent) {
        if std::mem::replace(&mut sent.committed, true) {
            return;
        }
        if sent.message.role == Role::Tool {
            sent.batch_start = Some(self.commit_results());
        } else {
            if !sent.message.attachments().is_empty() {
                self.confirm_files();
            }
            self.preamble_due = false;
            self.refresh_note = None;
            self.prefix_taken();
            self.config.background.message_arrived();
            self.user_context.clear();
            self.steered();
        }
        self.sync_state();
    }

    /// An interrupt after the headers must not immediately send the same results again
    /// when the turn closes. User context still waits for a confirmed delivery.
    pub(super) async fn after_headers<F: Future>(
        &mut self,
        part: F,
        sent: &mut Sent,
    ) -> Result<F::Output, Stop> {
        let result = self.race_answer(part, sent).await;
        if result.is_err() && sent.message.role == Role::Tool {
            self.commit_message(sent);
        }
        result
    }

    /// The stream of the answer to `sent` ended with `error`. If it was cut and the service has the
    /// answer, that is taken as if it had arrived. `Ok`: the answer is known to be whole, or it has
    /// calls to go on with.
    pub(super) async fn after_cut(
        &mut self,
        conversation: &str,
        sent: &mut Sent,
        error: ApiError,
        interruptible: bool,
    ) -> Result<(), Stop> {
        let cut = matches!(error, ApiError::Network { .. } | ApiError::Timeout { .. });
        if cut && sent.finished {
            return Ok(());
        }
        // Only a closing has a fixed deadline and commits at the headers. Results
        // before a queued message also use no_generate, but still need a lookup.
        if !cut || !interruptible {
            // The service may keep a part of an answer that ended with an error of its own too.
            if sent.has_begun() {
                self.remember_stop(sent);
            }
            return Err(error.into());
        }
        let backend = Arc::clone(&self.backend);
        let conversation = conversation.to_owned();
        let saved = async move {
            if let Some(client) = backend.attachment_client() {
                let history = client.get_conversation(&conversation).await?;
                let files = history
                    .messages
                    .iter()
                    .filter_map(|m| Some((m.uuid.clone(), history.attachments(&m.uuid)?.to_vec())))
                    .collect();
                Ok::<_, ApiError>((history.messages, files))
            } else {
                Ok((
                    backend.get_conversation(&conversation).await?,
                    HashMap::new(),
                ))
            }
        };
        // The stream is gone. Interrupting the lookup leaves unconfirmed results
        // for the same bounded closing as any other interrupted turn.
        let lookup = self.race_answer(saved, sent).await?;
        if let Err(e @ ApiError::ConversationTooLarge) = &lookup {
            self.warn(e.to_string());
        }
        let (saved, files) = lookup.unwrap_or_default();
        sent.saved_files = files;
        let Some(events) = sent.missed_events(&saved) else {
            self.without_answer(sent, &saved);
            return Err(error.into());
        };
        self.commit_message(sent);
        let taken = !events.is_empty();
        let mut answered = false;
        for event in events {
            sent.note_echo(&event, &mut self.steer.refused);
            match self.tools.with_real_names(event, &self.offered) {
                StreamEvent::AssistantMessage(answer) => {
                    answered = true;
                    self.show_rest(&std::mem::take(&mut sent.shown), &answer.text);
                    let perhaps_cut = answer.tool_calls.is_empty();
                    self.on_answer(answer, perhaps_cut);
                }
                event => self.on_stream_event(event),
            }
        }
        self.sync_state();
        if !taken {
            return Ok(());
        }
        if !answered {
            self.without_answer(sent, &saved);
            return Err(error.into());
        }
        let (message, result) = if self.pending.is_some() {
            (text::ANSWER_RECOVERED, Ok(()))
        } else {
            (text::ANSWER_PERHAPS_CUT, Err(error.into()))
        };
        self.emit(Event::Notice {
            message: message.to_owned(),
        });
        result
    }

    /// The user echo can reach the leaf through the stream or the lookup.
    fn without_answer(&mut self, sent: &Sent, saved: &[ConversationMessage]) {
        if sent.message.role == Role::User
            && self.leaf != sent.message.parent_uuid
            && let Some(id) = &self.leaf
            && saved.iter().any(|m| {
                &m.uuid == id
                    && m.role == "user"
                    && (sent.arrived.as_ref() == Some(id) || sent.is_saved_as(m))
            })
        {
            self.emit(Event::Notice {
                message: text::QUESTION_SAVED.to_owned(),
            });
        }
        self.remember_stop(sent);
    }

    /// The part of `text` behind what was `shown`, as a delta: a front end that shows an answer by
    /// its deltas would stop in the middle of it.
    fn show_rest(&self, shown: &str, text: &str) {
        if let Some(rest) = text.strip_prefix(shown)
            && !shown.is_empty()
            && !rest.is_empty()
        {
            self.emit(Event::TextDelta {
                text: rest.to_owned(),
            });
        }
    }
}

/// The only item; `None` when there are none or several.
fn only<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

/// `saved` is the result of the call `sent` answers: with the status we sent, or whatever the server
/// tool we accepted ended with.
fn answers_same_call(saved: &ConversationMessage, sent: &ToolContent) -> bool {
    saved.structured().is_some_and(|content| {
        content.tool_call_id.as_ref() == Some(&sent.tool_call_id)
            && (sent.status == ToolStatus::Accepted
                || same_status(sent.status, content.status.as_deref()))
    })
}

fn same_status(sent: ToolStatus, received: Option<&str>) -> bool {
    serde_json::to_value(sent).is_ok_and(|value| value.as_str() == received)
}

/// A saved result of a tool call.
fn is_result(message: &ConversationMessage) -> bool {
    message.role == "tool"
        && message
            .structured()
            .is_some_and(|content| content.tool_call_id.is_some())
}

/// An answer of the model that can be taken: it says something or calls tools, and every call is
/// whole. Its text may still be cut: the service saves an unfinished answer without any mark.
fn is_answer(message: &ConversationMessage) -> bool {
    message.role == "assistant"
        && message.structured().is_some_and(|content| {
            let calls = content.tool_calls.unwrap_or_default();
            let says = content.content.is_some_and(|text| !text.trim().is_empty());
            (says || !calls.is_empty()) && calls.iter().all(is_whole_call)
        })
}

/// Empty arguments are not whole, unlike `{}`: the name of a call comes before its arguments, so a
/// cut may leave a call that has none yet, and it must not run as if it had asked for none.
fn is_whole_call(call: &ToolCallChunk) -> bool {
    let filled = |field: &Option<String>| field.as_ref().is_some_and(|value| !value.is_empty());
    let whole = |arguments: &str| serde_json::from_str::<serde_json::Value>(arguments).is_ok();
    filled(&call.id)
        && call.function.as_ref().is_some_and(|function| {
            filled(&function.name) && function.arguments.as_deref().is_some_and(whole)
        })
}

/// The packet a stream brings a finished message with.
fn finished_packet(message: &ConversationMessage) -> Packet {
    Packet {
        uuid: Some(message.uuid.clone()),
        parent_uuid: message.parent_uuid.clone(),
        role: Some(message.role.clone()),
        content: message.structured(),
        finished: Some(true),
        ..Packet::default()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn saved(uuid: &str, parent: Option<&str>, role: &str, content: Value) -> ConversationMessage {
        ConversationMessage {
            uuid: uuid.to_owned(),
            parent_uuid: parent.map(str::to_owned),
            role: role.to_owned(),
            content,
            create_time: None,
        }
    }

    fn question(uuid: &str) -> ConversationMessage {
        saved(uuid, Some("a0"), "user", json!("вопрос"))
    }

    fn answer(uuid: &str, parent: &str) -> ConversationMessage {
        saved(uuid, Some(parent), "assistant", json!({"content": "ответ"}))
    }

    fn call(arguments: &str) -> ConversationMessage {
        let function = json!({"name": "read_file", "arguments": arguments});
        let calls = json!([{"id": "c1", "type": "function", "function": function}]);
        let content = json!({"content": "", "tool_calls": calls});
        saved("a1", Some("u1"), "assistant", content)
    }

    fn result(status: &str) -> ConversationMessage {
        let content = json!({"content": "r", "tool_call_id": "c0", "status": status});
        saved("t1", Some("a0"), "tool", content)
    }

    fn sent_question(arrived: Option<&str>) -> Sent {
        let message = OutgoingMessage::user(Some("a0".to_owned()), "вопрос", Vec::new());
        Sent {
            arrived: arrived.map(str::to_owned),
            ..Sent::new(message)
        }
    }

    fn sent_result(status: ToolStatus) -> Sent {
        let result = ToolContent {
            tool_call_id: "c0".to_owned(),
            status,
            content: None,
        };
        Sent::new(OutgoingMessage::tool_results("a0", vec![result]))
    }

    fn uuids(sent: &Sent, saved: &[ConversationMessage]) -> Option<Vec<String>> {
        let missed = sent.missed(saved)?;
        Some(missed.into_iter().map(|m| m.uuid.clone()).collect())
    }

    fn found(uuids: &[&str]) -> Option<Vec<String>> {
        Some(uuids.iter().map(|uuid| (*uuid).to_owned()).collect())
    }

    #[test]
    fn an_answer_below_our_message_is_found() {
        let list = [question("u1"), answer("a1", "u1")];
        assert_eq!(uuids(&sent_question(None), &list), found(&["u1", "a1"]));
        assert_eq!(uuids(&sent_question(Some("u1")), &list), found(&["a1"]));
        // The answer itself arrived, only the end of the stream did not.
        assert_eq!(uuids(&sent_question(Some("a1")), &list), found(&[]));
        let list = [question("u1"), call(r#"{"path":"a"}"#)];
        assert_eq!(uuids(&sent_question(Some("u1")), &list), found(&["a1"]));
        // A call that asks for nothing says so.
        let list = [question("u1"), call("{}")];
        assert_eq!(uuids(&sent_question(Some("u1")), &list), found(&["a1"]));
        // The status of an accepted server call is the one its result got.
        let list = [result("error"), answer("a1", "t1")];
        let accepted = sent_result(ToolStatus::Accepted);
        assert_eq!(uuids(&accepted, &list), found(&["t1", "a1"]));
    }

    #[test]
    fn only_a_question_without_an_echo_requires_a_full_history_match() {
        let mut list = [question("u1"), answer("a1", "u1")];
        list[0].content = Value::Null;
        let mut echoed = sent_question(Some("u1"));
        let mut sent = sent_question(None);
        assert_eq!(uuids(&echoed, &list), found(&["a1"]));
        assert_eq!(uuids(&sent, &list), None);

        let files = vec![AttachmentRef {
            uuid: "00000000-0000-4000-8000-000000000001".to_owned(),
        }];
        echoed.message = echoed.message.with_attachments(files.clone());
        assert_eq!(uuids(&echoed, &list), found(&["a1"]));
        list[0] = question("u1");
        sent.saved_files.insert("u1".to_owned(), files.clone());
        assert_eq!(uuids(&sent, &list), None);
        sent.message = sent.message.with_attachments(files);
        assert_eq!(uuids(&sent, &list), found(&["u1", "a1"]));
        list[0].parent_uuid = None;
        assert_eq!(uuids(&sent, &list), None);
        list[0] = question("u1");
        sent.saved_files.clear();
        assert_eq!(uuids(&sent, &list), None);
    }

    #[test]
    fn in_doubt_nothing_is_taken() {
        let empty = saved("a1", Some("u1"), "assistant", json!({"content": " "}));
        let circle = saved("u1", Some("a1"), "tool", json!({"tool_call_id": "c"}));
        let lists = [
            vec![],
            vec![question("u1")],
            vec![question("u1"), empty],
            vec![question("u1"), call(r#"{"path":"#)],
            // Cut right behind the name of the call.
            vec![question("u1"), call("")],
            vec![question("u1"), call(" \n")],
            // Two answers, and an answer that somebody has gone on from.
            vec![question("u1"), answer("a1", "u1"), answer("a2", "u1")],
            vec![
                question("u1"),
                answer("a1", "u1"),
                saved("u2", Some("a1"), "user", json!("дальше")),
            ],
            vec![circle, answer("a1", "u1")],
        ];
        for list in lists {
            let sent = sent_question(Some("u1"));
            assert_eq!(uuids(&sent, &list), None, "{list:?}");
        }
        // Without an echo: another text, another place, and the same message twice.
        let other_text = saved("u1", Some("a0"), "user", json!("другой"));
        let other_place = saved("u1", Some("b0"), "user", json!("вопрос"));
        let twice = vec![question("u1"), question("u2"), answer("a1", "u1")];
        for list in [
            vec![other_text, answer("a1", "u1")],
            vec![other_place, answer("a1", "u1")],
            twice,
        ] {
            assert_eq!(uuids(&sent_question(None), &list), None, "{list:?}");
        }
        // The call was answered with something else than we sent.
        let list = [result("ignored"), answer("a1", "t1")];
        assert_eq!(uuids(&sent_result(ToolStatus::Ok), &list), None);
        let list = [result("ok"), answer("a1", "t1")];
        assert_eq!(uuids(&sent_result(ToolStatus::Error), &list), None);
    }
}
