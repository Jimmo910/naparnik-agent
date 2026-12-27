//! Packets of one stream -> events: live deltas, final messages, echoes, server-tool activity.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

use crate::AttachmentRef;
use crate::diagnostics::Diagnostics;
use crate::error::{ApiError, render_error_value};
use crate::packet::{Packet, PacketContent, PacketView, ToolCallChunk, Usage};
use crate::text;
use crate::types::{OutgoingContent, OutgoingMessage, ToolStatus};

/// Why an assistant message ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    /// The message has tool calls; the server waits for a `role: tool` answer.
    ToolCalls,
    /// The turn is over.
    Stop,
    /// A value this client does not know.
    Other(String),
}

impl FinishReason {
    fn parse(s: &str) -> Self {
        match s {
            "tool_calls" => Self::ToolCalls,
            "stop" => Self::Stop,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// A complete tool call of an assistant message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// JSON text of the arguments, exactly as the model produced it.
    pub arguments: String,
}

/// A finished assistant message, taken from the final packet's `content` (it wins over the
/// accumulated deltas; the deltas are used only if the final packet has no `content`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AssistantMessage {
    pub uuid: String,
    pub parent_uuid: Option<String>,
    pub text: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<FinishReason>,
    pub usage: Option<Usage>,
    pub max_context_length: Option<u64>,
    /// Text that arrived as deltas (what a live view has already shown).
    pub streamed_text: String,
}

/// Who sent the echoed message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum EchoRole {
    User,
    #[serde(rename = "user")]
    UserWithAttachments {
        attachments: Vec<AttachmentRef>,
    },
    Tool,
}

/// What happened in a stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StreamEvent {
    /// The server stored a message we sent. The uuid of the last echo is the parent of the next
    /// assistant message (and of a question asked after closing calls with `no_generate`).
    Echo {
        uuid: String,
        parent_uuid: Option<String>,
        #[serde(flatten)]
        role: EchoRole,
        tool_call_id: Option<String>,
        status: Option<String>,
    },
    /// A new assistant message began.
    AssistantStarted {
        uuid: String,
        parent_uuid: Option<String>,
    },
    TextDelta {
        uuid: String,
        text: String,
    },
    ReasoningDelta {
        uuid: String,
        text: String,
    },
    /// A piece of a tool call; `id` and `name` come with the first piece of each `index`.
    ToolCallDelta {
        uuid: String,
        index: u32,
        id: Option<String>,
        name: Option<String>,
        arguments: String,
    },
    AssistantMessage(AssistantMessage),
    /// The result of a server tool (a `role: tool` message produced by the server).
    ToolMessage {
        uuid: String,
        parent_uuid: Option<String>,
        tool_call_id: Option<String>,
        name: Option<String>,
        status: Option<String>,
        content: Option<String>,
        /// `structured_content` of the result as compact JSON text (`None` when absent or null).
        structured_content: Option<String>,
    },
    /// A server tool is running.
    ServerToolProgress {
        tool_call_id: Option<String>,
        name: Option<String>,
    },
    /// What the service reports about the message of the event before it. Only a value that says
    /// something ([`Diagnostics::is_notable`]) makes an event.
    Diagnostics(Diagnostics),
    /// An error packet after the stream started.
    StreamError {
        error_type: Option<String>,
        message: String,
    },
}

impl StreamEvent {
    /// Only the references confirmed by the service in a user echo.
    pub fn attachments(&self) -> Option<&[AttachmentRef]> {
        match self {
            Self::Echo {
                role: EchoRole::UserWithAttachments { attachments },
                ..
            } => Some(attachments),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
struct Partial {
    parent_uuid: Option<String>,
    text: String,
    reasoning: String,
    calls: BTreeMap<u32, PartialCall>,
}

#[derive(Debug, Default)]
struct PartialCall {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
}

/// Turns the packets of ONE stream into [`StreamEvent`]s. Use a new assembler per stream.
///
/// A finished `role: tool` packet is a server tool's result ([`StreamEvent::ToolMessage`]) when it
/// answers a call we sent `accepted` for (the server sends no echo for `accepted`), or when it
/// comes after an assistant message of this stream. Other finished tool packets are echoes of the
/// results we sent. Build the assembler with [`MessageAssembler::for_outgoing`] so it knows the
/// accepted calls and whether an answer of the model is due ([`MessageAssembler::cut`]).
#[derive(Debug, Default)]
pub struct MessageAssembler {
    partial: HashMap<String, Partial>,
    open: Vec<String>,
    seen_assistant: bool,
    answer_due: bool,
    accepted_calls: HashSet<String>,
    last_echo_uuid: Option<String>,
    last_saved_uuid: Option<String>,
}

impl MessageAssembler {
    /// An assembler that assumes no server call was accepted by the sent message.
    pub fn new() -> Self {
        Self::default()
    }

    /// An assembler for the stream that answers `message`.
    pub fn for_outgoing(message: &OutgoingMessage) -> Self {
        let accepted_calls = match &message.content {
            OutgoingContent::ToolResults(results) => results
                .iter()
                .filter(|r| r.status == ToolStatus::Accepted)
                .map(|r| r.tool_call_id.clone())
                .collect(),
            OutgoingContent::Text(_) => HashSet::new(),
        };
        Self {
            answer_due: !message.no_generate,
            accepted_calls,
            ..Self::default()
        }
    }

    /// The uuid of the last message the server stored in this stream (an echo, a server tool
    /// result or a finished assistant message): the leaf of the branch.
    pub fn last_saved_uuid(&self) -> Option<&str> {
        self.last_saved_uuid.as_deref()
    }

    /// The uuid of the last echo seen so far.
    pub fn last_echo_uuid(&self) -> Option<&str> {
        self.last_echo_uuid.as_deref()
    }

    /// The uuid of an assistant message that started but has not finished (an interrupted
    /// stream leaves one; the server does not store it).
    pub fn unfinished_message(&self) -> Option<&str> {
        self.open.last().map(String::as_str)
    }

    /// The error of a stream that was closed here without an error of its own: a message of the
    /// model had begun and did not finish, or the request asked for an answer and none came (an
    /// echo, the progress of a server tool or its result are not one). A request with
    /// `no_generate` asks only to store the message: one finished packet is enough for it.
    pub fn cut(&self) -> Option<ApiError> {
        let reason = if self.unfinished_message().is_some() {
            text::STREAM_CUT
        } else if self.answer_due && !self.seen_assistant {
            text::NO_ANSWER
        } else if self.last_saved_uuid.is_none() {
            text::STREAM_EMPTY
        } else {
            return None;
        };
        Some(ApiError::Network {
            message: reason.to_owned(),
        })
    }

    /// Processes one packet.
    pub fn feed(&mut self, packet: &Packet) -> Vec<StreamEvent> {
        let mut events = self.message_events(packet);
        let notable = packet.diagnostics.as_ref().filter(|d| d.is_notable());
        events.extend(notable.cloned().map(StreamEvent::Diagnostics));
        events
    }

    fn user_echo(
        &mut self,
        uuid: &str,
        parent_uuid: Option<&str>,
        attachments: Option<&[AttachmentRef]>,
    ) -> StreamEvent {
        self.last_echo_uuid = Some(uuid.to_owned());
        self.last_saved_uuid = Some(uuid.to_owned());
        StreamEvent::Echo {
            uuid: uuid.to_owned(),
            parent_uuid: parent_uuid.map(str::to_owned),
            role: match attachments {
                Some(files) => EchoRole::UserWithAttachments {
                    attachments: files.to_vec(),
                },
                None => EchoRole::User,
            },
            tool_call_id: None,
            status: None,
        }
    }

    fn message_events(&mut self, packet: &Packet) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        match packet.view() {
            PacketView::Error { error, error_type } => events.push(StreamEvent::StreamError {
                error_type: error_type.map(str::to_owned),
                message: render_error_value(error),
            }),
            PacketView::Progress { tool_call_id, name } => {
                events.push(StreamEvent::ServerToolProgress {
                    tool_call_id: tool_call_id.map(str::to_owned),
                    name: name.map(str::to_owned),
                });
            }
            PacketView::UserEcho {
                uuid,
                parent_uuid,
                attachments,
            } => events.push(self.user_echo(uuid, parent_uuid, attachments)),
            PacketView::Tool {
                uuid,
                parent_uuid,
                content,
            } => {
                let field =
                    |f: fn(&PacketContent) -> &Option<String>| content.and_then(|c| f(c).clone());
                self.last_saved_uuid = Some(uuid.to_owned());
                let call_id = content.and_then(|c| c.tool_call_id.as_deref());
                let server_result = self.seen_assistant
                    || call_id.is_some_and(|id| self.accepted_calls.contains(id));
                if !server_result {
                    self.last_echo_uuid = Some(uuid.to_owned());
                    events.push(StreamEvent::Echo {
                        uuid: uuid.to_owned(),
                        parent_uuid: parent_uuid.map(str::to_owned),
                        role: EchoRole::Tool,
                        tool_call_id: field(|c| &c.tool_call_id),
                        status: field(|c| &c.status),
                    });
                } else {
                    events.push(StreamEvent::ToolMessage {
                        uuid: uuid.to_owned(),
                        parent_uuid: parent_uuid.map(str::to_owned),
                        tool_call_id: field(|c| &c.tool_call_id),
                        name: field(|c| &c.name),
                        status: field(|c| &c.status),
                        content: field(|c| &c.content),
                        structured_content: field(|c| &c.structured_content),
                    });
                }
            }
            PacketView::AssistantStarted {
                uuid,
                parent_uuid,
                delta,
            } => {
                self.seen_assistant = true;
                let partial = self.partial_for(uuid);
                partial.parent_uuid = parent_uuid.map(str::to_owned);
                events.push(StreamEvent::AssistantStarted {
                    uuid: uuid.to_owned(),
                    parent_uuid: parent_uuid.map(str::to_owned),
                });
                if let Some(delta) = delta {
                    self.apply_delta(uuid, delta, &mut events);
                }
            }
            PacketView::AssistantDelta { uuid, delta } => {
                self.apply_delta(uuid, delta, &mut events);
            }
            PacketView::AssistantFinal {
                uuid,
                parent_uuid,
                content,
                last_delta,
            } => {
                self.seen_assistant = true;
                if let Some(delta) = last_delta {
                    self.apply_delta(uuid, delta, &mut events);
                }
                let partial = self.partial.remove(uuid).unwrap_or_default();
                self.open.retain(|u| u != uuid);
                self.last_saved_uuid = Some(uuid.to_owned());
                events.push(StreamEvent::AssistantMessage(final_message(
                    uuid,
                    parent_uuid,
                    content,
                    partial,
                    packet,
                )));
            }
            PacketView::Unknown => {}
        }
        events
    }

    fn partial_for(&mut self, uuid: &str) -> &mut Partial {
        if !self.partial.contains_key(uuid) {
            self.open.push(uuid.to_owned());
        }
        self.partial.entry(uuid.to_owned()).or_default()
    }

    fn apply_delta(&mut self, uuid: &str, delta: &PacketContent, events: &mut Vec<StreamEvent>) {
        let partial = self.partial_for(uuid);
        // The model thinks before it speaks: a packet with both has the end of the reasoning and the
        // beginning of the text.
        if let Some(text) = delta.reasoning_content.as_deref().filter(|t| !t.is_empty()) {
            partial.reasoning.push_str(text);
            events.push(StreamEvent::ReasoningDelta {
                uuid: uuid.to_owned(),
                text: text.to_owned(),
            });
        }
        if let Some(text) = delta.content.as_deref().filter(|t| !t.is_empty()) {
            partial.text.push_str(text);
            events.push(StreamEvent::TextDelta {
                uuid: uuid.to_owned(),
                text: text.to_owned(),
            });
        }
        for (position, chunk) in delta.tool_calls.iter().flatten().enumerate() {
            let index = chunk
                .index
                .unwrap_or_else(|| u32::try_from(position).unwrap_or(u32::MAX));
            let slot = partial.calls.entry(index).or_default();
            let id = chunk.id.clone().filter(|s| !s.is_empty());
            let name = chunk
                .function
                .as_ref()
                .and_then(|f| f.name.clone())
                .filter(|s| !s.is_empty());
            let arguments = chunk
                .function
                .as_ref()
                .and_then(|f| f.arguments.clone())
                .unwrap_or_default();
            if let Some(id) = &id {
                slot.id = Some(id.clone());
            }
            if let Some(name) = &name {
                slot.name = Some(name.clone());
            }
            slot.arguments.push_str(&arguments);
            if id.is_some() || name.is_some() || !arguments.is_empty() {
                events.push(StreamEvent::ToolCallDelta {
                    uuid: uuid.to_owned(),
                    index,
                    id,
                    name,
                    arguments,
                });
            }
        }
    }
}

fn final_message(
    uuid: &str,
    parent_uuid: Option<&str>,
    content: Option<&PacketContent>,
    partial: Partial,
    packet: &Packet,
) -> AssistantMessage {
    let (text, reasoning, tool_calls) = match content {
        Some(c) => (
            c.content.clone().unwrap_or_default(),
            c.reasoning_content.clone().unwrap_or_default(),
            c.tool_calls
                .iter()
                .flatten()
                .map(complete_call)
                .collect::<Vec<_>>(),
        ),
        None => (
            partial.text.clone(),
            partial.reasoning.clone(),
            partial
                .calls
                .values()
                .map(|c| ToolCall {
                    id: c.id.clone().unwrap_or_default(),
                    name: c.name.clone().unwrap_or_default(),
                    arguments: c.arguments.clone(),
                })
                .collect(),
        ),
    };
    let details = packet.details.as_ref();
    AssistantMessage {
        uuid: uuid.to_owned(),
        parent_uuid: parent_uuid.map(str::to_owned).or(partial.parent_uuid),
        text,
        reasoning,
        tool_calls,
        finish_reason: details
            .and_then(|d| d.finish_reason.as_deref())
            .map(FinishReason::parse),
        usage: packet.usage.clone(),
        max_context_length: details.and_then(|d| d.max_context_length),
        streamed_text: partial.text,
    }
}

fn complete_call(chunk: &ToolCallChunk) -> ToolCall {
    let function = chunk.function.as_ref();
    ToolCall {
        id: chunk.id.clone().unwrap_or_default(),
        name: function.and_then(|f| f.name.clone()).unwrap_or_default(),
        arguments: function
            .and_then(|f| f.arguments.clone())
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn feed_all(packets: &[Value]) -> Vec<StreamEvent> {
        feed_with(MessageAssembler::new(), packets)
    }

    fn feed_with(mut asm: MessageAssembler, packets: &[Value]) -> Vec<StreamEvent> {
        packets
            .iter()
            .flat_map(|v| asm.feed(&serde_json::from_value::<Packet>(v.clone()).unwrap()))
            .collect()
    }

    fn messages(events: &[StreamEvent]) -> Vec<&AssistantMessage> {
        events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::AssistantMessage(m) => Some(m),
                _ => None,
            })
            .collect()
    }

    fn text_deltas(events: &[StreamEvent]) -> String {
        events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::TextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn start(uuid: &str, parent: &str) -> Value {
        json!({"uuid": uuid, "parent_uuid": parent, "role": "assistant", "content": null,
               "content_delta": null, "finished": false})
    }

    #[expect(clippy::needless_pass_by_value)] // gates: existing offender
    fn delta(uuid: &str, d: Value) -> Value {
        json!({"uuid": uuid, "parent_uuid": null, "role": null, "content": null,
               "content_delta": d, "finished": false})
    }

    #[expect(clippy::needless_pass_by_value)] // gates: existing offender
    fn final_packet(uuid: &str, parent: &str, content: Value, last: Value, reason: &str) -> Value {
        json!({"uuid": uuid, "parent_uuid": parent, "role": "assistant", "content": content,
               "content_delta": last, "finished": true,
               "details": {"finish_reason": reason, "max_context_length": 384000},
               "usage": {"prompt_tokens": 10, "cached_tokens": 4, "completion_tokens": 3,
                         "reasoning_tokens": 0, "total_tokens": 13}})
    }

    #[test]
    fn last_delta_in_final_packet_is_emitted() {
        let events = feed_all(&[
            start("a", "u"),
            delta("a", json!({"content": "Hel"})),
            final_packet(
                "a",
                "u",
                json!({"content": "Hello"}),
                json!({"content": "lo"}),
                "stop",
            ),
        ]);
        assert_eq!(text_deltas(&events), "Hello");
        // The delta comes before the final message.
        let pos_delta = events
            .iter()
            .rposition(|e| matches!(e, StreamEvent::TextDelta { .. }));
        let pos_msg = events
            .iter()
            .position(|e| matches!(e, StreamEvent::AssistantMessage(_)));
        assert!(pos_delta < pos_msg);
        let m = messages(&events)[0];
        assert_eq!(m.streamed_text, "Hello");
        assert_eq!(m.finish_reason, Some(FinishReason::Stop));
        assert_eq!(m.max_context_length, Some(384000));
        assert_eq!(m.usage.as_ref().unwrap().total_tokens, Some(13));
    }

    #[test]
    fn reasoning_comes_before_the_text_of_its_packet() {
        let both = json!({"content": "Да", "reasoning_content": "думаю"});
        let events = feed_all(&[start("a", "u"), delta("a", both)]);
        assert!(matches!(events[1], StreamEvent::ReasoningDelta { .. }));
        assert!(matches!(events[2], StreamEvent::TextDelta { .. }));
    }

    #[test]
    fn final_content_wins_over_accumulated_deltas() {
        let events = feed_all(&[
            start("a", "u"),
            delta(
                "a",
                json!({"content": "draft text", "reasoning_content": "think"}),
            ),
            final_packet(
                "a",
                "u",
                json!({"content": "final text", "reasoning_content": "final think", "tool_calls": null}),
                json!(null),
                "stop",
            ),
        ]);
        let m = messages(&events)[0];
        assert_eq!(m.text, "final text");
        assert_eq!(m.reasoning, "final think");
        assert_eq!(m.streamed_text, "draft text");
        assert_eq!(m.parent_uuid.as_deref(), Some("u"));
    }

    #[test]
    fn deltas_are_used_when_final_has_no_content() {
        let events = feed_all(&[
            start("a", "u"),
            delta("a", json!({"content": "only deltas"})),
            final_packet("a", "u", json!(null), json!(null), "stop"),
        ]);
        assert_eq!(messages(&events)[0].text, "only deltas");
    }

    #[test]
    fn tool_call_arguments_accumulate_per_index() {
        let tc = |index: u32, id: Option<&str>, name: Option<&str>, args: &str| {
            json!({"index": index, "id": id, "type": "function",
                   "function": {"name": name, "arguments": args}})
        };
        let mut asm = MessageAssembler::new();
        let mut events = Vec::new();
        for v in [
            start("a", "u"),
            delta(
                "a",
                json!({"tool_calls": [tc(0, Some("c0"), Some("read_file"), "{\"pa")]}),
            ),
            delta(
                "a",
                json!({"tool_calls": [tc(1, Some("c1"), Some("list_dir"), "{\"path\"")]}),
            ),
            delta(
                "a",
                json!({"tool_calls": [tc(0, None, None, "th\": \"a\"}")]}),
            ),
            delta("a", json!({"tool_calls": [tc(1, None, None, ": \".\"}")]})),
        ] {
            events.extend(asm.feed(&serde_json::from_value(v).unwrap()));
        }
        let partial = &asm.partial["a"];
        assert_eq!(partial.calls[&0].arguments, "{\"path\": \"a\"}");
        assert_eq!(partial.calls[&0].name.as_deref(), Some("read_file"));
        assert_eq!(partial.calls[&1].arguments, "{\"path\": \".\"}");
        assert_eq!(partial.calls[&1].id.as_deref(), Some("c1"));
        assert_eq!(asm.unfinished_message(), Some("a"));

        // Without content in the final packet the accumulated calls form the message, by index.
        events.extend(
            asm.feed(
                &serde_json::from_value(final_packet(
                    "a",
                    "u",
                    json!(null),
                    json!(null),
                    "tool_calls",
                ))
                .unwrap(),
            ),
        );
        let m = messages(&events)[0];
        assert_eq!(
            m.tool_calls,
            vec![
                ToolCall {
                    id: "c0".into(),
                    name: "read_file".into(),
                    arguments: "{\"path\": \"a\"}".into()
                },
                ToolCall {
                    id: "c1".into(),
                    name: "list_dir".into(),
                    arguments: "{\"path\": \".\"}".into()
                },
            ]
        );
        assert_eq!(m.finish_reason, Some(FinishReason::ToolCalls));
        assert_eq!(asm.unfinished_message(), None);
        let first = events.iter().find_map(|e| match e {
            StreamEvent::ToolCallDelta {
                index: 0, id, name, ..
            } => Some((id.clone(), name.clone())),
            _ => None,
        });
        assert_eq!(first, Some((Some("c0".into()), Some("read_file".into()))));
    }

    #[test]
    fn progress_packets_do_not_create_messages() {
        let events = feed_all(&[
            json!({"uuid": "", "parent_uuid": null, "role": "tool", "type": "tool",
            "content": null, "content_delta": {"tool_call_id": "c1", "name": "mcp__syntax-checker__validate"},
            "finished": false}),
        ]);
        assert_eq!(
            events,
            vec![StreamEvent::ServerToolProgress {
                tool_call_id: Some("c1".into()),
                name: Some("mcp__syntax-checker__validate".into())
            }]
        );
    }

    #[test]
    fn echoes_expose_their_uuid() {
        let mut asm = MessageAssembler::new();
        let echo = |uuid: &str, parent: &str, call: &str| {
            json!({"uuid": uuid, "parent_uuid": parent, "role": "tool", "finished": true,
                   "content": {"content": "r", "tool_call_id": call, "name": "read_file", "status": "ok"}})
        };
        let mut events = Vec::new();
        for v in [echo("t1", "a", "c0"), echo("t2", "t1", "c1")] {
            events.extend(asm.feed(&serde_json::from_value(v).unwrap()));
        }
        assert_eq!(asm.last_echo_uuid(), Some("t2"));
        assert_eq!(
            events[1],
            StreamEvent::Echo {
                uuid: "t2".into(),
                parent_uuid: Some("t1".into()),
                role: EchoRole::Tool,
                tool_call_id: Some("c1".into()),
                status: Some("ok".into()),
            }
        );
        let user = feed_all(&[
            json!({"uuid": "q", "parent_uuid": null, "role": "user", "finished": true}),
        ]);
        assert!(
            matches!(&user[0], StreamEvent::Echo { uuid, role: EchoRole::User, .. } if uuid == "q")
        );
    }

    #[test]
    fn several_messages_and_server_tool_results_in_one_stream() {
        // We answered a client call c0 (`ok`) and accepted a server call c1 in one message.
        let sent = OutgoingMessage::tool_results(
            "a0",
            vec![
                crate::ToolContent {
                    tool_call_id: "c0".into(),
                    status: ToolStatus::Ok,
                    content: Some("r".into()),
                },
                crate::ToolContent {
                    tool_call_id: "c1".into(),
                    status: ToolStatus::Accepted,
                    content: None,
                },
            ],
        );
        let events = feed_with(
            MessageAssembler::for_outgoing(&sent),
            &[
                json!({"uuid": "e0", "parent_uuid": "a0", "role": "tool", "finished": true,
                   "content": {"content": "r", "tool_call_id": "c0", "name": "read_file", "status": "ok"}}),
                json!({"uuid": "", "role": "tool", "finished": false,
                   "content_delta": {"tool_call_id": "c1", "name": "mcp__syntax-checker__validate"}}),
                json!({"uuid": "r1", "parent_uuid": "e0", "role": "tool", "finished": true,
                   "content": {"content": "{\"ok\":true}", "tool_call_id": "c1", "name": "mcp__syntax-checker__validate", "status": "ok"}}),
                start("a1", "r1"),
                final_packet(
                    "a1",
                    "r1",
                    json!({"content": "", "tool_calls": [{"id": "c2", "type": "function",
                "function": {"name": "mcp__syntax-checker__validate", "arguments": "{}"}}]}),
                    json!(null),
                    "tool_calls",
                ),
                json!({"uuid": "r2", "parent_uuid": "a1", "role": "tool", "finished": true,
                   "content": {"content": "second", "tool_call_id": "c2", "name": "mcp__syntax-checker__validate", "status": "ok"}}),
                start("a2", "r2"),
                delta("a2", json!({"content": "Done"})),
                final_packet("a2", "r2", json!({"content": "Done"}), json!(null), "stop"),
            ],
        );
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| match e {
                StreamEvent::Echo { .. } => "echo",
                StreamEvent::ServerToolProgress { .. } => "progress",
                StreamEvent::ToolMessage { .. } => "tool",
                StreamEvent::AssistantStarted { .. } => "start",
                StreamEvent::TextDelta { .. } => "text",
                StreamEvent::AssistantMessage(_) => "message",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "echo", "progress", "tool", "start", "message", "tool", "start", "text", "message"
            ]
        );
        let msgs = messages(&events);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].tool_calls[0].id, "c2");
        assert_eq!(msgs[1].text, "Done");
        let StreamEvent::ToolMessage {
            content, status, ..
        } = &events[2]
        else {
            panic!()
        };
        assert_eq!(content.as_deref(), Some("{\"ok\":true}"));
        assert_eq!(status.as_deref(), Some("ok"));
    }

    #[test]
    fn accepted_server_result_without_progress_is_not_an_echo() {
        let sent = OutgoingMessage::tool_results(
            "a0",
            vec![crate::ToolContent {
                tool_call_id: "c1".into(),
                status: ToolStatus::Accepted,
                content: None,
            }],
        );
        let packets = [
            json!({"uuid": "r1", "parent_uuid": "a0", "role": "tool", "finished": true,
                   "content": {"content": "res", "tool_call_id": "c1", "name": "mcp__x", "status": "ok"}}),
            start("a1", "r1"),
            final_packet("a1", "r1", json!({"content": "ok"}), json!(null), "stop"),
        ];
        let mut asm = MessageAssembler::for_outgoing(&sent);
        let events: Vec<StreamEvent> = packets
            .iter()
            .flat_map(|v| asm.feed(&serde_json::from_value::<Packet>(v.clone()).unwrap()))
            .collect();
        assert!(
            matches!(&events[0], StreamEvent::ToolMessage { uuid, status: Some(st), .. } if uuid == "r1" && st == "ok"),
            "{events:?}"
        );
        assert_eq!(asm.last_echo_uuid(), None);
        assert_eq!(asm.last_saved_uuid(), Some("a1"));
        // A user message accepts nothing: the same packet is an echo there.
        let echo = feed_all(&packets[..1]);
        assert!(matches!(&echo[0], StreamEvent::Echo { .. }));
    }

    #[test]
    fn leaf_is_the_last_saved_message() {
        let mut asm = MessageAssembler::new();
        for v in [
            json!({"uuid": "q", "role": "user", "finished": true}),
            start("a", "q"),
        ] {
            asm.feed(&serde_json::from_value(v).unwrap());
        }
        // The stream broke before the final packet: the leaf is the echo.
        assert_eq!(asm.last_saved_uuid(), Some("q"));
        assert_eq!(asm.unfinished_message(), Some("a"));
    }

    #[test]
    fn error_packet_becomes_stream_error() {
        let events = feed_all(&[
            start("a", "u"),
            json!({"error": {"message": "model overloaded"}, "error_type": "llm"}),
        ]);
        assert_eq!(
            events[1],
            StreamEvent::StreamError {
                error_type: Some("llm".into()),
                message: "model overloaded".into()
            }
        );
    }

    #[test]
    fn empty_deltas_emit_nothing() {
        let events = feed_all(&[
            start("a", "u"),
            delta(
                "a",
                json!({"content": "", "reasoning_content": null, "tool_calls": null}),
            ),
        ]);
        assert_eq!(events.len(), 1);
    }
}
