//! One SSE packet of a message stream, and a typed view of what it means.

use serde::de::{DeserializeOwned, Deserializer, Error as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AttachmentRef;
use crate::diagnostics::{Diagnostics, diagnostics_or_none};
use crate::types::attachments_or_none;

/// A packet as it comes from the server. Every field is optional; unknown fields are ignored.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Packet {
    #[serde(default)]
    pub uuid: Option<String>,
    #[serde(default)]
    pub parent_uuid: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    /// UUIDs returned on a user echo or a tool result, in message order.
    #[serde(default, deserialize_with = "attachments_or_none")]
    pub attachments: Option<Vec<AttachmentRef>>,
    /// `"chat_assistant"`, `"tool"`, `"chat_skill_user"`, `null` in deltas.
    #[serde(default, rename = "type")]
    pub message_type: Option<String>,
    /// The whole message (final assistant packet, tool echo / result). `None` if `null` or not an
    /// object (a user echo carries `null`).
    #[serde(default, deserialize_with = "object_or_none")]
    pub content: Option<PacketContent>,
    /// A delta of an assistant message, the last delta inside a final packet, or the
    /// `{tool_call_id, name}` of a server-tool progress packet.
    #[serde(default, deserialize_with = "object_or_none")]
    pub content_delta: Option<PacketContent>,
    #[serde(default)]
    pub finished: Option<bool>,
    #[serde(default)]
    pub details: Option<PacketDetails>,
    #[serde(default)]
    pub usage: Option<Usage>,
    /// `None` also for a value of an unexpected shape.
    #[serde(default, deserialize_with = "diagnostics_or_none")]
    pub diagnostics: Option<Diagnostics>,
    /// Present only in an in-stream error packet.
    #[serde(default)]
    pub error: Option<Value>,
    #[serde(default)]
    pub error_type: Option<String>,
}

/// Content or delta of a message. Assistant messages use `content`, `reasoning_content` and
/// `tool_calls`; tool messages use `content`, `tool_call_id`, `name` and `status`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct PacketContent {
    /// Text. A non-string value (structured tool output) is kept as compact JSON text.
    #[serde(default, deserialize_with = "string_or_json")]
    pub content: Option<String>,
    #[serde(default)]
    pub reasoning_content: Option<String>,
    #[serde(default, deserialize_with = "tool_calls_or_none")]
    pub tool_calls: Option<Vec<ToolCallChunk>>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// The structured result of a server tool (e.g. `{"title": ...}` of `RenameChat`), as
    /// compact JSON text.
    #[serde(default, deserialize_with = "string_or_json")]
    pub structured_content: Option<String>,
}

/// A tool call: complete in a final packet, a piece (with `index`) in a delta.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ToolCallChunk {
    #[serde(default)]
    pub index: Option<u32>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, rename = "type")]
    pub call_type: Option<String>,
    #[serde(default)]
    pub function: Option<FunctionChunk>,
}

/// Name and (a piece of) the JSON arguments of a called function.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct FunctionChunk {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub arguments: Option<String>,
}

/// `details` of a packet; only the useful fields.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct PacketDetails {
    #[serde(default)]
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub max_context_length: Option<u64>,
}

/// Token usage of one assistant message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    #[serde(default)]
    pub cached_tokens: Option<u64>,
    #[serde(default)]
    pub completion_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
}

/// What a packet means (`docs/NAPARNIK_API.md` §4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PacketView<'a> {
    /// `{"error": ..., "error_type": ...}` without `uuid`: an error after the stream started.
    Error {
        error: &'a Value,
        error_type: Option<&'a str>,
    },
    /// `uuid == ""`: a server tool is running. Not part of the history.
    Progress {
        tool_call_id: Option<&'a str>,
        name: Option<&'a str>,
    },
    /// A finished `role: user` packet: the echo of the sent user message.
    UserEcho {
        uuid: &'a str,
        parent_uuid: Option<&'a str>,
        attachments: Option<&'a [AttachmentRef]>,
    },
    /// A finished `role: tool` packet: an echo of a sent tool result or a server tool's result.
    Tool {
        uuid: &'a str,
        parent_uuid: Option<&'a str>,
        content: Option<&'a PacketContent>,
    },
    /// `role: assistant`, not finished: announces the uuid of a new assistant message.
    AssistantStarted {
        uuid: &'a str,
        parent_uuid: Option<&'a str>,
        delta: Option<&'a PacketContent>,
    },
    /// `role: null`, not finished, with `content_delta`: a piece of an assistant message.
    AssistantDelta {
        uuid: &'a str,
        delta: &'a PacketContent,
    },
    /// `role: assistant`, finished: the whole message, plus the last delta.
    AssistantFinal {
        uuid: &'a str,
        parent_uuid: Option<&'a str>,
        content: Option<&'a PacketContent>,
        last_delta: Option<&'a PacketContent>,
    },
    /// Anything else (ignored).
    Unknown,
}

impl Packet {
    /// Classifies the packet.
    pub fn view(&self) -> PacketView<'_> {
        if let Some(error) = self.error.as_ref().filter(|e| !e.is_null())
            && self.uuid.is_none()
        {
            return PacketView::Error {
                error,
                error_type: self.error_type.as_deref(),
            };
        }
        let Some(uuid) = self.uuid.as_deref() else {
            return PacketView::Unknown;
        };
        if uuid.is_empty() {
            let delta = self.content_delta.as_ref();
            return PacketView::Progress {
                tool_call_id: delta.and_then(|d| d.tool_call_id.as_deref()),
                name: delta.and_then(|d| d.name.as_deref()),
            };
        }
        let parent_uuid = self.parent_uuid.as_deref();
        let finished = self.finished.unwrap_or(false);
        match (self.role.as_deref(), finished) {
            (Some("user"), true) => PacketView::UserEcho {
                uuid,
                parent_uuid,
                attachments: self.attachments.as_deref(),
            },
            (Some("tool"), true) => PacketView::Tool {
                uuid,
                parent_uuid,
                content: self.content.as_ref(),
            },
            (Some("assistant"), true) => PacketView::AssistantFinal {
                uuid,
                parent_uuid,
                content: self.content.as_ref(),
                last_delta: self.content_delta.as_ref(),
            },
            (Some("assistant"), false) => PacketView::AssistantStarted {
                uuid,
                parent_uuid,
                delta: self.content_delta.as_ref(),
            },
            (None, false) => match self.content_delta.as_ref() {
                Some(delta) => PacketView::AssistantDelta { uuid, delta },
                None => PacketView::Unknown,
            },
            _ => PacketView::Unknown,
        }
    }
}

/// `null` or a non-object -> `None`; an object -> the typed struct (its own field errors count).
fn object_or_none<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    match Value::deserialize(deserializer)? {
        v @ Value::Object(_) => serde_json::from_value(v)
            .map(Some)
            .map_err(D::Error::custom),
        _ => Ok(None),
    }
}

fn tool_calls_or_none<'de, D>(deserializer: D) -> Result<Option<Vec<ToolCallChunk>>, D::Error>
where
    D: Deserializer<'de>,
{
    match Value::deserialize(deserializer)? {
        Value::String(s) if s.is_empty() => Ok(None),
        value => serde_json::from_value(value).map_err(D::Error::custom),
    }
}

/// A string stays a string, `null` is `None`, anything else becomes compact JSON text.
fn string_or_json<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Value::deserialize(deserializer)? {
        Value::Null => None,
        Value::String(s) => Some(s),
        other => Some(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn packet(v: Value) -> Packet {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn unknown_fields_and_missing_fields_are_fine() {
        let p = packet(json!({"uuid": "u", "whatever": [1, 2], "diagnostics": {"x": 1}}));
        assert_eq!(p.uuid.as_deref(), Some("u"));
        assert_eq!(p.finished, None);
        assert_eq!(p.view(), PacketView::Unknown);
    }

    #[test]
    fn views() {
        let err = packet(json!({"error": "boom", "error_type": "llm"}));
        assert!(matches!(
            err.view(),
            PacketView::Error {
                error_type: Some("llm"),
                ..
            }
        ));

        let progress = packet(json!({"uuid": "", "role": "tool", "finished": false,
            "content_delta": {"tool_call_id": "c1", "name": "mcp__x"}}));
        assert_eq!(
            progress.view(),
            PacketView::Progress {
                tool_call_id: Some("c1"),
                name: Some("mcp__x")
            }
        );

        let echo = packet(json!({"uuid": "u1", "parent_uuid": null, "role": "user",
            "content": null, "finished": true}));
        assert_eq!(
            echo.view(),
            PacketView::UserEcho {
                uuid: "u1",
                parent_uuid: None,
                attachments: None
            }
        );

        // A user echo with a string content is still an echo.
        let echo =
            packet(json!({"uuid": "u1", "role": "user", "content": "text", "finished": true}));
        assert!(matches!(echo.view(), PacketView::UserEcho { .. }));

        let started = packet(
            json!({"uuid": "a", "parent_uuid": "u1", "role": "assistant",
            "finished": false}),
        );
        assert!(matches!(
            started.view(),
            PacketView::AssistantStarted { uuid: "a", .. }
        ));

        let delta = packet(json!({"uuid": "a", "role": null, "finished": false,
            "content_delta": {"content": "hi"}}));
        assert!(matches!(
            delta.view(),
            PacketView::AssistantDelta { uuid: "a", .. }
        ));

        let fin = packet(json!({"uuid": "a", "role": "assistant", "finished": true,
            "content": {"content": "hi", "tool_calls": null}}));
        assert!(matches!(
            fin.view(),
            PacketView::AssistantFinal { uuid: "a", .. }
        ));

        let tool = packet(json!({"uuid": "t", "role": "tool", "finished": true,
            "content": {"content": {"structured": true}, "tool_call_id": "c1", "status": "ok"}}));
        let PacketView::Tool {
            content: Some(c), ..
        } = tool.view()
        else {
            panic!()
        };
        assert_eq!(c.content.as_deref(), Some(r#"{"structured":true}"#));
        assert_eq!(c.status.as_deref(), Some("ok"));
    }

    #[test]
    fn error_field_with_uuid_is_not_an_error_packet() {
        let p = packet(json!({"uuid": "x", "error": "e", "role": "assistant", "finished": false}));
        assert!(matches!(p.view(), PacketView::AssistantStarted { .. }));
        let p = packet(json!({"error": null, "uuid": null}));
        assert_eq!(p.view(), PacketView::Unknown);
    }

    #[test]
    fn wrong_typed_field_inside_object_is_an_error() {
        let r: Result<Packet, _> =
            serde_json::from_value(json!({"uuid": "a", "content_delta": {"tool_calls": "nope"}}));
        assert!(r.is_err());
    }
}
