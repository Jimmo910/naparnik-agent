//! Request and response bodies of the REST endpoints (`docs/NAPARNIK_API.md` §2-3).

use std::collections::{HashMap, HashSet};

use serde::ser::{Error as _, SerializeMap};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::packet::PacketContent;
use crate::{AttachmentRef, text};

/// An explicit `null` becomes the type's default.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Body of `POST /conversations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConversationParams {
    pub ui_language: String,
    pub programming_language: String,
    pub script_language: String,
    pub title: Option<String>,
}

impl Default for ConversationParams {
    fn default() -> Self {
        Self {
            ui_language: "ru".to_owned(),
            programming_language: "1c".to_owned(),
            script_language: "ru".to_owned(),
            title: None,
        }
    }
}

/// Answer of `POST /conversations`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreatedConversation {
    pub uuid: String,
    #[serde(default)]
    pub create_time: Option<String>,
}

/// Answer of `GET /conversations`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConversationList {
    #[serde(default)]
    pub conversations: Vec<ConversationSummary>,
}

/// One row of the conversation list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConversationSummary {
    pub uuid: String,
    #[serde(default)]
    pub skill_name: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub create_time: Option<String>,
    #[serde(default)]
    pub last_activity: Option<String>,
}

/// Answer of `GET /conversations/{uuid}`: the flat list of messages; the tree is by `parent_uuid`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(from = "History")]
pub struct Conversation {
    pub uuid: String,
    pub create_time: Option<String>,
    pub skill_name: Option<String>,
    pub title: Option<String>,
    pub details: Option<Value>,
    pub messages: Vec<ConversationMessage>,
    attachments: HashMap<String, Vec<AttachmentRef>>,
}

impl Conversation {
    /// Files of one stored message, in the order returned by the service.
    pub fn attachments(&self, message_uuid: &str) -> Option<&[AttachmentRef]> {
        self.attachments.get(message_uuid).map(Vec::as_slice)
    }
}

// Keep the message type used and constructed by existing history consumers unchanged.
#[derive(Deserialize)]
struct History {
    uuid: String,
    create_time: Option<String>,
    skill_name: Option<String>,
    title: Option<String>,
    details: Option<Value>,
    #[serde(default)]
    messages: Vec<HistoryMessage>,
}

#[derive(Deserialize)]
struct HistoryMessage {
    #[serde(flatten)]
    message: ConversationMessage,
    #[serde(default, deserialize_with = "attachments_or_none")]
    attachments: Option<Vec<AttachmentRef>>,
}

// Never drop a message or return a partial set of references for an unfamiliar wire shape.
pub(crate) fn attachments_or_none<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<AttachmentRef>>, D::Error> {
    let Value::Array(items) = Value::deserialize(deserializer)? else {
        return Ok(None);
    };
    Ok(items
        .iter()
        .map(|item| {
            let uuid = item.get("uuid")?.as_str()?;
            (!uuid.trim().is_empty()).then(|| AttachmentRef {
                uuid: uuid.to_owned(),
            })
        })
        .collect())
}

impl From<History> for Conversation {
    fn from(history: History) -> Self {
        let mut attachments = HashMap::new();
        let mut messages = Vec::with_capacity(history.messages.len());
        for entry in history.messages {
            if let Some(files) = entry.attachments {
                attachments.insert(entry.message.uuid.clone(), files);
            }
            messages.push(entry.message);
        }
        Self {
            uuid: history.uuid,
            create_time: history.create_time,
            skill_name: history.skill_name,
            title: history.title,
            details: history.details,
            messages,
            attachments,
        }
    }
}

/// A stored message. `content` is a string for `user`, an object for `assistant` and `tool`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ConversationMessage {
    pub uuid: String,
    #[serde(default)]
    pub parent_uuid: Option<String>,
    pub role: String,
    #[serde(default)]
    pub content: Value,
    #[serde(default)]
    pub create_time: Option<String>,
}

impl ConversationMessage {
    /// The text of a user message.
    pub fn user_text(&self) -> Option<&str> {
        self.content.as_str()
    }

    /// The structured content of an assistant or tool message.
    pub fn structured(&self) -> Option<PacketContent> {
        match &self.content {
            v @ Value::Object(_) => serde_json::from_value(v.clone()).ok(),
            _ => None,
        }
    }
}

/// Answer of `GET /budget`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Budget {
    #[serde(default)]
    pub limits: BudgetLimits,
}

/// The two limits of a key.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct BudgetLimits {
    #[serde(default)]
    pub sliding_5h: Option<BudgetLimit>,
    #[serde(default)]
    pub weekly: Option<BudgetLimit>,
}

/// One limit: how much is used and when it resets (`resets_at` may be `null`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct BudgetLimit {
    /// `null` counts as 0.
    #[serde(default, deserialize_with = "null_as_default")]
    pub used_percent: f64,
    #[serde(default)]
    pub resets_at: Option<String>,
}

/// Answer of `GET /conversations/{uuid}/context_tokens`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct ContextTokens {
    /// `null` counts as 0.
    #[serde(default, deserialize_with = "null_as_default")]
    pub token_count: u64,
    /// `null` counts as 0 (unknown).
    #[serde(default, deserialize_with = "null_as_default")]
    pub max_context_length: u64,
}

/// Result of `POST /conversations/{uuid}/compact`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompactStatus {
    /// `compact_finished`
    Finished,
    /// `compact_limited`
    Limited,
    /// A status this client does not know.
    Other(String),
}

impl CompactStatus {
    /// Maps the server's `result.status`.
    pub fn parse(s: &str) -> Self {
        match s {
            "compact_finished" => Self::Finished,
            "compact_limited" => Self::Limited,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// A client tool offered to the model. Name: `^[a-zA-Z0-9_-]+$`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientTool {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

/// Status of one tool result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    // Client tools.
    Ok,
    Error,
    Timeout,
    Rejected,
    Ignored,
    // Server tools: only `Accepted` or `Rejected`.
    Accepted,
}

/// One element of the `content` list of a `role: tool` message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolContent {
    pub tool_call_id: String,
    pub status: ToolStatus,
    /// Result text or a comment; serialized as `null` when absent.
    pub content: Option<String>,
}

/// Who sends a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Tool,
}

/// `content` of an outgoing message: text for `user`, a list of results for `tool`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum OutgoingContent {
    Text(String),
    ToolResults(Vec<ToolContent>),
}

/// Body of `POST /conversations/{uuid}/messages`.
#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingMessage {
    /// `null` only for the first message of a conversation.
    pub parent_uuid: Option<String>,
    pub role: Role,
    pub content: OutgoingContent,
    /// Only with `role: user`; must be repeated in every user message.
    pub tools: Vec<ClientTool>,
    /// Store the message without generating an answer.
    pub no_generate: bool,
    attachments: Vec<AttachmentRef>,
}

impl Serialize for OutgoingMessage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("parent_uuid", &self.parent_uuid)?;
        map.serialize_entry("role", &self.role)?;
        map.serialize_entry("content", &self.content)?;
        if !self.tools.is_empty() {
            map.serialize_entry("tools", &self.tools)?;
        }
        if self.no_generate {
            map.serialize_entry("no_generate", &true)?;
        }
        if !self.attachments().is_empty() {
            if !matches!(&self.content, OutgoingContent::Text(s) if !s.trim().is_empty()) {
                return Err(S::Error::custom(text::ATTACHMENT_NEEDS_TEXT));
            }
            map.serialize_entry("attachments", &self.attachments)?;
        }
        map.end()
    }
}

impl OutgoingMessage {
    /// A user message.
    pub fn user(
        parent_uuid: Option<String>,
        text: impl Into<String>,
        tools: Vec<ClientTool>,
    ) -> Self {
        Self {
            parent_uuid,
            role: Role::User,
            content: OutgoingContent::Text(text.into()),
            tools,
            no_generate: false,
            attachments: Vec::new(),
        }
    }

    /// Answers to all tool calls of one assistant message (`parent_uuid` = its uuid).
    pub fn tool_results(parent_uuid: impl Into<String>, results: Vec<ToolContent>) -> Self {
        Self {
            parent_uuid: Some(parent_uuid.into()),
            role: Role::Tool,
            content: OutgoingContent::ToolResults(results),
            tools: Vec::new(),
            no_generate: false,
            attachments: Vec::new(),
        }
    }

    /// Attach already uploaded files to a question. Tool messages never carry references.
    pub fn with_attachments(mut self, mut files: Vec<AttachmentRef>) -> Self {
        if self.role == Role::User {
            // Two uploads of identical bytes can return the same UUID.
            let mut seen = HashSet::new();
            files.retain(|file| seen.insert(file.uuid.clone()));
            self.attachments = files;
        }
        self
    }

    pub fn attachments(&self) -> &[AttachmentRef] {
        if self.role == Role::User {
            &self.attachments
        } else {
            &[]
        }
    }

    /// Store without generation (closing calls before a new question).
    pub fn without_generation(mut self) -> Self {
        self.no_generate = true;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn user_message_body() {
        let m = OutgoingMessage::user(None, "привет", vec![]);
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            json!({"parent_uuid": null, "role": "user", "content": "привет"})
        );
        let tool = ClientTool {
            name: "read_file".into(),
            description: "d".into(),
            parameters: json!({"type": "object"}),
        };
        let m = OutgoingMessage::user(Some("p".into()), "q", vec![tool]);
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            json!({"parent_uuid": "p", "role": "user", "content": "q",
                   "tools": [{"name": "read_file", "description": "d", "parameters": {"type": "object"}}]})
        );
    }

    #[test]
    fn tool_message_body() {
        let m = OutgoingMessage::tool_results(
            "a1",
            vec![
                ToolContent {
                    tool_call_id: "c1".into(),
                    status: ToolStatus::Accepted,
                    content: None,
                },
                ToolContent {
                    tool_call_id: "c2".into(),
                    status: ToolStatus::Rejected,
                    content: Some("нет".into()),
                },
            ],
        )
        .without_generation();
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            json!({"parent_uuid": "a1", "role": "tool", "no_generate": true, "content": [
                {"tool_call_id": "c1", "status": "accepted", "content": null},
                {"tool_call_id": "c2", "status": "rejected", "content": "нет"}
            ]})
        );
    }

    #[test]
    fn statuses_serialize_lowercase() {
        for (s, w) in [
            (ToolStatus::Ok, "ok"),
            (ToolStatus::Error, "error"),
            (ToolStatus::Timeout, "timeout"),
            (ToolStatus::Rejected, "rejected"),
            (ToolStatus::Ignored, "ignored"),
            (ToolStatus::Accepted, "accepted"),
        ] {
            assert_eq!(serde_json::to_value(s).unwrap(), json!(w));
        }
    }

    #[test]
    fn budget_with_null_reset() {
        let b: Budget = serde_json::from_value(json!({"limits": {
            "sliding_5h": {"used_percent": 12.5, "resets_at": "2026-12-17T20:00:00.000000+00:00"},
            "weekly": {"used_percent": 3.0, "resets_at": null}}}))
        .unwrap();
        assert_eq!(b.limits.sliding_5h.unwrap().used_percent, 12.5);
        assert_eq!(b.limits.weekly.unwrap().resets_at, None);
    }

    #[test]
    fn explicit_nulls_in_numbers() {
        let b: Budget = serde_json::from_value(json!({"limits": {
            "sliding_5h": {"used_percent": null, "resets_at": null}, "weekly": null}}))
        .unwrap();
        assert_eq!(b.limits.sliding_5h.unwrap().used_percent, 0.0);
        assert_eq!(b.limits.weekly, None);
        let t: ContextTokens =
            serde_json::from_value(json!({"token_count": null, "max_context_length": null}))
                .unwrap();
        assert_eq!((t.token_count, t.max_context_length), (0, 0));
        let t: ContextTokens = serde_json::from_value(json!({"token_count": 5})).unwrap();
        assert_eq!((t.token_count, t.max_context_length), (5, 0));
    }

    #[test]
    fn compact_status_parse() {
        assert_eq!(
            CompactStatus::parse("compact_finished"),
            CompactStatus::Finished
        );
        assert_eq!(
            CompactStatus::parse("compact_limited"),
            CompactStatus::Limited
        );
        assert_eq!(CompactStatus::parse("x"), CompactStatus::Other("x".into()));
    }
}
