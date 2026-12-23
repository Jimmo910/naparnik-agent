//! Builds SSE bodies shaped like the real server's packets (see the `typo_fix` fixture).

use serde_json::{Value, json};

/// Composes a stream packet by packet. Every packet is `data: {json}` + an empty line.
#[derive(Debug, Clone, Default)]
pub struct SseBuilder {
    out: String,
    diagnostics: Option<Value>,
}

impl SseBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Any JSON packet.
    pub fn packet(mut self, packet: &Value) -> Self {
        let mut packet = packet.clone();
        if let Some(diagnostics) = self.diagnostics.take() {
            packet["diagnostics"] = diagnostics;
        }
        self.out.push_str("data: ");
        self.out.push_str(&packet.to_string());
        self.out.push_str("\n\n");
        self
    }

    /// The next packet (an object) carries this value as its `diagnostics`.
    pub fn diagnostics(mut self, value: Value) -> Self {
        self.diagnostics = Some(value);
        self
    }

    /// Raw text appended as is (comments, malformed data, ...).
    pub fn raw(mut self, text: &str) -> Self {
        self.out.push_str(text);
        self
    }

    /// Echo of a sent user message.
    pub fn user_echo(self, uuid: &str, parent_uuid: Option<&str>) -> Self {
        self.packet(&json!({
            "uuid": uuid, "parent_uuid": parent_uuid, "role": "user", "type": "chat_skill_user",
            "content": null, "content_delta": null, "finished": true,
            "details": {"finish_reason": null, "max_context_length": null},
            "usage": null, "diagnostics": {"ignored_tool_call_ids": []}
        }))
    }

    /// Echo of one sent tool result (or a server tool's result: the shape is the same).
    pub fn tool_message(
        self,
        uuid: &str,
        parent_uuid: &str,
        tool_call_id: &str,
        name: &str,
        status: &str,
        content: Option<&str>,
    ) -> Self {
        self.packet(&json!({
            "uuid": uuid, "parent_uuid": parent_uuid, "role": "tool", "type": "tool",
            "content": {"content": content, "tool_call_id": tool_call_id, "name": name,
                        "status": status, "details": null, "structured_content": null,
                        "attachments": null},
            "content_delta": null, "finished": true,
            "details": {"finish_reason": null, "max_context_length": null},
            "usage": null, "diagnostics": null
        }))
    }

    /// Announcement of a new assistant message.
    pub fn assistant_start(self, uuid: &str, parent_uuid: &str) -> Self {
        self.packet(&json!({
            "uuid": uuid, "parent_uuid": parent_uuid, "role": "assistant", "type": "chat_assistant",
            "content": null, "content_delta": null, "finished": false,
            "details": null, "usage": null, "diagnostics": null
        }))
    }

    #[expect(clippy::needless_pass_by_value)] // gates: existing offender
    fn delta(self, uuid: &str, delta: Value) -> Self {
        self.packet(&json!({
            "uuid": uuid, "parent_uuid": null, "role": null, "type": null, "content": null,
            "content_delta": delta, "finished": false,
            "details": null, "usage": null, "diagnostics": null
        }))
    }

    /// A text delta.
    pub fn text(self, uuid: &str, text: &str) -> Self {
        self.delta(
            uuid,
            json!({"content": text, "reasoning_content": null, "tool_calls": null}),
        )
    }

    /// A reasoning delta.
    pub fn reasoning(self, uuid: &str, text: &str) -> Self {
        self.delta(
            uuid,
            json!({"content": null, "reasoning_content": text, "tool_calls": null}),
        )
    }

    /// A piece of a tool call (`id` and `name` only in the first piece of an index).
    pub fn tool_call_chunk(
        self,
        uuid: &str,
        index: u32,
        id: Option<&str>,
        name: Option<&str>,
        arguments: &str,
    ) -> Self {
        self.delta(
            uuid,
            json!({"content": null, "reasoning_content": null, "tool_calls": [{
                "index": index, "id": id, "type": if id.is_some() { json!("function") } else { Value::Null },
                "function": {"name": name, "arguments": arguments}
            }]}),
        )
    }

    /// The final packet of an assistant message. `calls` are `(id, name, arguments)`;
    /// `last_text` is the last text delta carried by the final packet (the real server does that).
    pub fn assistant_final(
        self,
        uuid: &str,
        parent_uuid: &str,
        text: &str,
        calls: &[(&str, &str, &str)],
        finish_reason: &str,
        last_text: Option<&str>,
    ) -> Self {
        let tool_calls: Value = if calls.is_empty() {
            Value::Null
        } else {
            calls
                .iter()
                .map(|(id, name, args)| {
                    json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})
                })
                .collect()
        };
        self.packet(&json!({
            "uuid": uuid, "parent_uuid": parent_uuid, "role": "assistant", "type": "chat_assistant",
            "content": {"content": text, "reasoning_content": null, "tool_calls": tool_calls},
            "content_delta": {"content": last_text, "reasoning_content": null, "tool_calls": null},
            "finished": true,
            "details": {"finish_reason": finish_reason, "max_context_length": 384000},
            "usage": {"prompt_tokens": 1200, "cached_tokens": 1024, "completion_tokens": 30,
                      "reasoning_tokens": 0, "total_tokens": 1230},
            "diagnostics": null
        }))
    }

    /// Progress of a server tool (`uuid: ""`).
    pub fn progress(self, tool_call_id: &str, name: &str) -> Self {
        self.packet(&json!({
            "uuid": "", "parent_uuid": null, "role": "tool", "type": "tool", "content": null,
            "content_delta": {"tool_call_id": tool_call_id, "name": name}, "finished": false
        }))
    }

    /// An error packet after the stream started.
    pub fn error(self, error_type: &str, message: &str) -> Self {
        self.packet(&json!({"error": message, "error_type": error_type}))
    }

    /// A complete simple answer: user echo, assistant start, `text` in two deltas (the second
    /// inside the final packet), final with `finish_reason: stop`.
    pub fn answer(user_uuid: &str, assistant_uuid: &str, text: &str) -> Self {
        let split = text
            .char_indices()
            .nth(text.chars().count() / 2)
            .map_or(text.len(), |(i, _)| i);
        let (first, last) = text.split_at(split);
        Self::new()
            .user_echo(user_uuid, None)
            .assistant_start(assistant_uuid, user_uuid)
            .text(assistant_uuid, first)
            .assistant_final(assistant_uuid, user_uuid, text, &[], "stop", Some(last))
    }

    pub fn build(self) -> String {
        self.out
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.out.into_bytes()
    }
}

/// Cuts `bytes` into pieces of `size` bytes (the last may be shorter); cuts may fall inside
/// UTF-8 sequences on purpose.
pub fn split_every(bytes: &[u8], size: usize) -> Vec<Vec<u8>> {
    bytes.chunks(size.max(1)).map(<[u8]>::to_vec).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_data_lines_with_blank_separator() {
        let s = SseBuilder::new()
            .progress("c1", "mcp__x")
            .error("llm", "boom")
            .build();
        let parts: Vec<&str> = s.split("\n\n").filter(|p| !p.is_empty()).collect();
        assert_eq!(parts.len(), 2);
        let first: Value = serde_json::from_str(parts[0].strip_prefix("data: ").unwrap()).unwrap();
        assert_eq!(first["uuid"], "");
        assert_eq!(first["content_delta"]["name"], "mcp__x");
        let second: Value = serde_json::from_str(parts[1].strip_prefix("data: ").unwrap()).unwrap();
        assert_eq!(second, json!({"error": "boom", "error_type": "llm"}));
    }

    #[test]
    fn answer_splits_text_between_delta_and_final() {
        let s = SseBuilder::answer("u", "a", "Привет!").build();
        let packets: Vec<Value> = s
            .split("\n\n")
            .filter(|p| !p.is_empty())
            .map(|p| serde_json::from_str(p.strip_prefix("data: ").unwrap()).unwrap())
            .collect();
        assert_eq!(packets.len(), 4);
        let delta = packets[2]["content_delta"]["content"].as_str().unwrap();
        let last = packets[3]["content_delta"]["content"].as_str().unwrap();
        assert_eq!(format!("{delta}{last}"), "Привет!");
        assert!(!delta.is_empty() && !last.is_empty());
        assert_eq!(packets[3]["content"]["content"], "Привет!");
        assert_eq!(packets[3]["details"]["finish_reason"], "stop");
    }

    #[test]
    fn split_every_cuts_inside_utf8() {
        let parts = split_every("ёж".as_bytes(), 1);
        assert_eq!(parts.len(), 4);
        assert_eq!(parts.concat(), "ёж".as_bytes());
    }
}
