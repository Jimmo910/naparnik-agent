//! API errors: HTTP errors before a stream, errors inside a stream, transport failures.

use std::fmt;
use std::time::Duration;

use serde_json::Value;

use crate::key::ApiKey;
use crate::{AttachmentStatus, text};

/// Which wait ran out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutKind {
    /// Connecting to the server (DNS, TCP, TLS) took longer than the connect timeout: nothing
    /// was sent.
    Connect,
    /// A whole ordinary (non-stream) request, or waiting for the response headers of a stream.
    Request,
    /// No bytes arrived in an open stream for the idle timeout.
    StreamIdle,
}

impl fmt::Display for TimeoutKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Connect => text::TIMEOUT_CONNECT,
            Self::Request => text::TIMEOUT_REQUEST,
            Self::StreamIdle => text::TIMEOUT_STREAM_IDLE,
        })
    }
}

/// An error from the Naparnik API or from the way to it. Never contains the API key.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ApiError {
    /// The server answered with an HTTP error status (before any stream started).
    #[error("{} (HTTP {status}{}): {message}", text::HTTP_ERROR, type_suffix(.error_type))]
    Http {
        status: u16,
        error_type: Option<String>,
        message: String,
        /// The server's `Retry-After` as parsed, if it sent one: data for the caller's own text,
        /// never part of [`ApiError`]'s own message.
        retry_after: Option<Duration>,
    },
    /// An error packet inside a stream that had already started with HTTP 200.
    #[error("{}{}: {message}", text::STREAM_ERROR, type_suffix(.error_type))]
    Stream {
        error_type: Option<String>,
        message: String,
    },
    /// Connection failed or broke.
    #[error("{}: {message}", text::NETWORK_ERROR)]
    Network { message: String },
    /// The server sent something that could not be decoded.
    #[error("{}: {message}", text::DECODE_ERROR)]
    Decode { message: String },
    #[error("{}", text::conversation_too_large(crate::client::response::LIMIT_MIB))]
    ConversationTooLarge,
    /// A timeout ran out.
    #[error("{}: {kind}", text::TIMEOUT_ERROR)]
    Timeout { kind: TimeoutKind },
    /// A file-specific HTTP or stream error, with the original error intact.
    #[error("{source}")]
    Attachment {
        details: AttachmentFailure,
        #[source]
        source: Box<ApiError>,
    },
    /// Safe explanation of an attachment failure, without the response body.
    #[error("{message}")]
    AttachmentMessage {
        kind: ErrorKind,
        message: String,
        rate_limit: Option<RateLimit>,
    },
    #[error("{}", text::CANCELLED)]
    Cancelled,
    #[error("{}", text::INVALID_FILENAME)]
    InvalidFilename,
    #[error("{}", text::FILE_TOO_LARGE)]
    FileTooLarge,
    #[error("{}", text::FILE_SIZE_MISMATCH)]
    FileSizeMismatch,
}

/// Live details for the caller. A refusal can name a file even without a usable wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimit {
    pub wait: Option<Duration>,
    pub filename: Option<String>,
}

/// The structured part of the two object-valued attachment errors.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct AttachmentFailure {
    pub attachment_uuid: String,
    pub status: AttachmentStatus,
}

/// File-specific actions are distinct from the general categories in [`ErrorKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentErrorCode {
    NotReady,
    ProcessingFailed,
    TooManyAttachments,
    FileTooLarge,
    UnsupportedMediaType,
}

impl AttachmentErrorCode {
    fn parse(code: &str) -> Option<Self> {
        Some(match code {
            "attachment_not_ready" => Self::NotReady,
            "attachment_processing_failed" => Self::ProcessingFailed,
            "too_many_attachments" => Self::TooManyAttachments,
            "file_too_large" => Self::FileTooLarge,
            "unsupported_media_type" => Self::UnsupportedMediaType,
            _ => return None,
        })
    }
}

fn type_suffix(error_type: &Option<String>) -> String {
    match error_type {
        Some(t) if !t.is_empty() => format!(", {t}"),
        _ => String::new(),
    }
}

/// The client could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("{}: {url} ({reason})", text::BUILD_BAD_URL)]
    InvalidBaseUrl { url: String, reason: String },
    #[error("{}: {message}", text::BUILD_HTTP)]
    Http { message: String },
}

/// What the client should do about an error (`docs/NAPARNIK_API.md` §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// 401: the key was not accepted - suggest `naparnik login`.
    Unauthorized,
    /// 402 `budget_exceeded`: show the limits and their reset time.
    BudgetExceeded,
    /// 402 `no_active_tariff`: the key has no active subscription.
    NoActiveTariff,
    /// 403: access denied or the conversation belongs to someone else.
    AccessDenied,
    /// 404: the conversation (or other resource) is gone.
    NotFound,
    /// 409: a generation is already running.
    Conflict,
    /// 422: the request was malformed (a client bug).
    Validation,
    /// 424: not enough context (title generation) - skip silently.
    InsufficientContext,
    /// 429: retry with a growing pause.
    RateLimited,
    /// 5xx or an internal error inside a stream.
    Server,
    /// Transport failure.
    Network,
    /// A timeout.
    Timeout,
    /// Undecodable response.
    Decode,
    /// Anything else.
    Other,
}

impl ErrorKind {
    /// Maps the server's `error_type` code; `None` for codes this client does not know.
    pub fn from_error_type(error_type: &str) -> Option<Self> {
        if let Some(code) = AttachmentErrorCode::parse(error_type) {
            return Some(match code {
                AttachmentErrorCode::TooManyAttachments | AttachmentErrorCode::ProcessingFailed => {
                    Self::Validation
                }
                // In particular, a pending file must not trigger the generic 409 retry.
                _ => Self::Other,
            });
        }
        Some(match error_type {
            "no_token" | "invalid_token" | "token_not_found" => Self::Unauthorized,
            "budget_exceeded" => Self::BudgetExceeded,
            "no_active_tariff" => Self::NoActiveTariff,
            "access_denied" | "user_conversation_conflict" => Self::AccessDenied,
            "resource_not_found" => Self::NotFound,
            "conflict" => Self::Conflict,
            "validation" => Self::Validation,
            "insufficient_context" => Self::InsufficientContext,
            "rate_limit_exceeded" => Self::RateLimited,
            "internal" | "connection" | "database" | "llm" => Self::Server,
            _ => return None,
        })
    }

    /// Fallback by HTTP status when the `error_type` is missing or unknown.
    pub fn from_status(status: u16) -> Self {
        match status {
            401 => Self::Unauthorized,
            402 => Self::BudgetExceeded,
            403 => Self::AccessDenied,
            404 => Self::NotFound,
            409 => Self::Conflict,
            422 => Self::Validation,
            424 => Self::InsufficientContext,
            429 => Self::RateLimited,
            500..=599 => Self::Server,
            _ => Self::Other,
        }
    }
}

/// The longest wait a person is told about: a longer `Retry-After` is not a wait the server meant.
const LONGEST_WAIT: Duration = Duration::from_secs(86_400);

impl ApiError {
    /// The class of the error, from `error_type` first and the HTTP status second.
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Http {
                status, error_type, ..
            } => error_type
                .as_deref()
                .and_then(ErrorKind::from_error_type)
                .unwrap_or_else(|| ErrorKind::from_status(*status)),
            Self::Stream { error_type, .. } => error_type
                .as_deref()
                .and_then(ErrorKind::from_error_type)
                .unwrap_or(ErrorKind::Other),
            Self::Network { .. } => ErrorKind::Network,
            Self::Decode { .. } | Self::ConversationTooLarge => ErrorKind::Decode,
            Self::Timeout { .. } => ErrorKind::Timeout,
            Self::Attachment { source, .. } => source.kind(),
            Self::AttachmentMessage { kind, .. } => *kind,
            Self::Cancelled => ErrorKind::Other,
            Self::InvalidFilename | Self::FileTooLarge | Self::FileSizeMismatch => {
                ErrorKind::Validation
            }
        }
    }

    /// The HTTP status, for [`ApiError::Http`].
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Http { status, .. } => Some(*status),
            Self::Attachment { source, .. } => source.status(),
            _ => None,
        }
    }

    /// The server's `error_type` code, if any.
    pub fn error_type(&self) -> Option<&str> {
        match self {
            Self::Http { error_type, .. } | Self::Stream { error_type, .. } => {
                error_type.as_deref()
            }
            Self::Attachment { source, .. } => source.error_type(),
            _ => None,
        }
    }

    /// The wait the server asked for, when it can be told to a person: above zero and no longer
    /// than a day. `None` when it sent no `Retry-After` or an unreadable one. The error's own text
    /// never names it: the caller decides whether and how to say it.
    pub fn retry_after(&self) -> Option<Duration> {
        let wait = match self {
            Self::Http { retry_after, .. } => *retry_after,
            Self::Attachment { source, .. } => source.retry_after(),
            _ => None,
        }?;
        (!wait.is_zero() && wait <= LONGEST_WAIT).then_some(wait)
    }

    /// Preserve the status-based advice even when the body names another kind of error.
    pub fn rate_limit(&self) -> Option<RateLimit> {
        if let Self::AttachmentMessage { rate_limit, .. } = self {
            return rate_limit.clone();
        }
        (self.status() == Some(429) || self.kind() == ErrorKind::RateLimited).then(|| RateLimit {
            wait: self.retry_after(),
            filename: None,
        })
    }

    pub fn attachment_code(&self) -> Option<AttachmentErrorCode> {
        if matches!(self, Self::FileTooLarge) {
            return Some(AttachmentErrorCode::FileTooLarge);
        }
        AttachmentErrorCode::parse(self.error_type()?)
    }

    pub fn attachment(&self) -> Option<&AttachmentFailure> {
        match self {
            Self::Attachment { details, .. } => Some(details),
            _ => None,
        }
    }

    pub(crate) fn with_attachment(self, value: Option<&Value>) -> Self {
        if matches!(
            self.attachment_code(),
            Some(AttachmentErrorCode::NotReady | AttachmentErrorCode::ProcessingFailed)
        ) && let Some(value) = value
            && let Ok(details) = serde::Deserialize::deserialize(value)
        {
            return Self::Attachment {
                details,
                source: Box::new(self),
            };
        }
        self
    }

    /// Builds an [`ApiError::Http`] from a status and an error body
    /// `{"error": string | object | list, "error_type": "..."}`. Never echo a raw 422 body.
    pub fn from_http_body(status: u16, body: &[u8]) -> Self {
        Self::http_body(status, body, None, None)
    }

    pub(crate) fn http_body(
        status: u16,
        body: &[u8],
        key: Option<&ApiKey>,
        retry_after: Option<Duration>,
    ) -> Self {
        let parsed = serde_json::from_slice::<Value>(body).unwrap_or(Value::Null);
        let detail = parsed.get("error").or_else(|| parsed.get("detail"));
        let code = parsed.get("error_type").and_then(Value::as_str);
        if status == 422 || detail.is_some() || code.is_some() {
            let value = detail.or_else(|| parsed.is_array().then_some(&parsed));
            let error = Self::Http {
                status,
                error_type: code.map(str::to_owned),
                message: render_detail(value.unwrap_or(&Value::Null), status == 422),
                retry_after,
            }
            .with_attachment(value);
            return match key {
                Some(key) => error.redact(key),
                None => error,
            };
        }
        let mut raw = String::from_utf8_lossy(body);
        if let Some(key) = key
            && raw.contains(key.expose_secret())
        {
            raw = raw.replace(key.expose_secret(), "***").into();
        }
        let raw = raw.trim();
        Self::Http {
            status,
            error_type: None,
            message: if raw.is_empty() {
                text::NO_DETAILS.to_owned()
            } else {
                truncate_chars(raw, 300)
            },
            retry_after,
        }
    }

    pub(crate) fn redact(mut self, key: &ApiKey) -> Self {
        self.hide_key(key);
        self
    }

    fn hide_key(&mut self, key: &ApiKey) {
        let hide = |s: &mut String| *s = s.replace(key.expose_secret(), "***");
        match self {
            Self::Http {
                error_type,
                message,
                ..
            }
            | Self::Stream {
                error_type,
                message,
            } => {
                if let Some(code) = error_type {
                    hide(code);
                }
                hide(message);
            }
            Self::Decode { message }
            | Self::Network { message }
            | Self::AttachmentMessage { message, .. } => hide(message),
            Self::Attachment { source, details } => {
                source.hide_key(key);
                hide(&mut details.attachment_uuid);
                if let AttachmentStatus::Unknown(value) = &mut details.status {
                    hide(value);
                }
            }
            Self::Timeout { .. }
            | Self::ConversationTooLarge
            | Self::Cancelled
            | Self::InvalidFilename
            | Self::FileTooLarge
            | Self::FileSizeMismatch => {}
        }
    }

    /// Builds an [`ApiError::Stream`] from the fields of an in-stream error packet.
    pub fn from_stream_packet(error: &Value, error_type: Option<&str>) -> Self {
        Self::Stream {
            error_type: error_type.map(str::to_owned),
            message: render_error_value(error),
        }
        .with_attachment(Some(error))
    }
}

/// Renders the `error` field of an error body as readable text.
///
/// A string stays as is. A 422 list of `{type, loc, msg, input}` becomes
/// `"body.tools.0.name: String should match ..."` items joined with `"; "`.
/// Validation items never include the request body (`input`) or the validator's context (`ctx`).
pub fn render_error_value(error: &Value) -> String {
    render_detail(error, false)
}

fn render_detail(error: &Value, validation: bool) -> String {
    match error {
        Value::Null => text::NO_DETAILS.to_owned(),
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(render_validation_item).collect();
            if parts.is_empty() {
                text::NO_DETAILS.to_owned()
            } else {
                parts.join("; ")
            }
        }
        Value::Object(map) => {
            if let Some(message) = ["message", "msg"]
                .iter()
                .find_map(|k| map.get(*k).and_then(Value::as_str))
            {
                message.to_owned()
            } else if let Some(detail) = map.get("detail") {
                render_detail(detail, true)
            } else if validation || map.contains_key("input") || map.contains_key("ctx") {
                text::NO_DETAILS.to_owned()
            } else {
                error.to_string()
            }
        }
        other => other.to_string(),
    }
}

fn render_validation_item(item: &Value) -> String {
    let msg = item.get("msg").and_then(Value::as_str);
    let loc = item.get("loc").and_then(Value::as_array).map(|parts| {
        parts
            .iter()
            .filter_map(|p| match p {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(".")
    });
    match (loc, msg) {
        (Some(loc), Some(msg)) if !loc.is_empty() => format!("{loc}: {msg}"),
        (_, Some(msg)) => msg.to_owned(),
        _ => render_detail(item, true),
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((idx, _)) => format!("{}…", &s[..idx]),
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn error_type_table() {
        let cases = [
            ("no_token", ErrorKind::Unauthorized),
            ("invalid_token", ErrorKind::Unauthorized),
            ("token_not_found", ErrorKind::Unauthorized),
            ("budget_exceeded", ErrorKind::BudgetExceeded),
            ("no_active_tariff", ErrorKind::NoActiveTariff),
            ("access_denied", ErrorKind::AccessDenied),
            ("user_conversation_conflict", ErrorKind::AccessDenied),
            ("resource_not_found", ErrorKind::NotFound),
            ("conflict", ErrorKind::Conflict),
            ("validation", ErrorKind::Validation),
            ("insufficient_context", ErrorKind::InsufficientContext),
            ("rate_limit_exceeded", ErrorKind::RateLimited),
            ("internal", ErrorKind::Server),
            ("connection", ErrorKind::Server),
            ("database", ErrorKind::Server),
            ("llm", ErrorKind::Server),
        ];
        for (code, kind) in cases {
            assert_eq!(ErrorKind::from_error_type(code), Some(kind), "{code}");
        }
        assert_eq!(ErrorKind::from_error_type("something_new"), None);
    }

    #[test]
    fn pending_file_is_not_a_concurrent_generation() {
        let error = ApiError::from_http_body(
            409,
            br#"{"error_type":"attachment_not_ready","error":{"message":"pending",
                 "attachment_uuid":"00000000-0000-4000-8000-000000000010","status":"uploaded"}}"#,
        );
        assert_ne!(error.kind(), ErrorKind::Conflict);
        assert_eq!(error.status(), Some(409));
        assert_eq!(error.error_type(), Some("attachment_not_ready"));
    }

    #[test]
    fn kind_prefers_error_type_then_status() {
        let e = ApiError::from_http_body(402, br#"{"error":"x","error_type":"no_active_tariff"}"#);
        assert_eq!(e.kind(), ErrorKind::NoActiveTariff);
        let e = ApiError::from_http_body(402, br#"{"error":"x","error_type":"budget_exceeded"}"#);
        assert_eq!(e.kind(), ErrorKind::BudgetExceeded);
        let e = ApiError::from_http_body(401, br#"{"error":"x","error_type":"brand_new_code"}"#);
        assert_eq!(e.kind(), ErrorKind::Unauthorized);
        let e = ApiError::from_http_body(503, b"<html>Service Unavailable</html>");
        assert_eq!(e.kind(), ErrorKind::Server);
        assert_eq!(e.status(), Some(503));
        assert_eq!(ErrorKind::from_status(418), ErrorKind::Other);
        let e = ApiError::from_stream_packet(&json!("boom"), Some("llm"));
        assert_eq!(e.kind(), ErrorKind::Server);
        assert_eq!(
            ApiError::from_stream_packet(&json!("?"), None).kind(),
            ErrorKind::Other
        );
    }

    #[test]
    fn http_body_string_error() {
        let e = ApiError::from_http_body(
            401,
            br#"{"error":"No token provided","error_type":"no_token"}"#,
        );
        assert_eq!(
            e,
            ApiError::Http {
                status: 401,
                error_type: Some("no_token".into()),
                message: "No token provided".into(),
                retry_after: None
            }
        );
        assert_eq!(e.error_type(), Some("no_token"));
        let shown = e.to_string();
        assert!(
            shown.contains("401")
                && shown.contains("no_token")
                && shown.contains("No token provided")
        );
    }

    #[test]
    fn validation_list_is_rendered_readably() {
        let body = json!({
            "error": [
                {"type": "string_pattern_mismatch", "loc": ["body", "tools", 0, "name"],
                 "msg": "String should match pattern '^[a-zA-Z0-9_-]+$'", "input": "выполнить"},
                {"type": "missing", "loc": ["body", "role"], "msg": "Field required"}
            ],
            "error_type": "validation"
        });
        let e = ApiError::from_http_body(422, body.to_string().as_bytes());
        let ApiError::Http { message, .. } = &e else {
            panic!("not http: {e:?}")
        };
        assert_eq!(
            message,
            "body.tools.0.name: String should match pattern '^[a-zA-Z0-9_-]+$'; body.role: Field required"
        );
        assert_eq!(e.kind(), ErrorKind::Validation);
    }

    #[test]
    fn render_other_shapes() {
        assert_eq!(render_error_value(&json!({"message": "m"})), "m");
        assert_eq!(render_error_value(&json!({"a": 1})), r#"{"a":1}"#);
        assert_eq!(render_error_value(&json!(null)), text::NO_DETAILS);
        assert_eq!(render_error_value(&json!([])), text::NO_DETAILS);
        assert_eq!(render_error_value(&json!(["plain"])), "plain");
        assert_eq!(render_error_value(&json!(42)), "42");
    }

    #[test]
    fn non_json_body_is_kept_as_truncated_text() {
        let long = "x".repeat(1000);
        let ApiError::Http {
            message,
            error_type,
            ..
        } = ApiError::from_http_body(500, long.as_bytes())
        else {
            panic!("not http")
        };
        assert_eq!(error_type, None);
        assert_eq!(message.chars().count(), 301);
        let ApiError::Http { message, .. } = ApiError::from_http_body(502, b"") else {
            panic!("not http")
        };
        assert_eq!(message, text::NO_DETAILS);
    }

    /// The wait is data for the caller's own text: it never changes the error's message, which
    /// goes into events, journals and `exec --json`.
    #[test]
    fn the_wait_is_data_and_not_part_of_the_message() {
        let limited = |wait: Option<Duration>| ApiError::Http {
            status: 429,
            error_type: Some("rate_limit_exceeded".into()),
            message: "Too many requests".into(),
            retry_after: wait,
        };
        let e = limited(Some(Duration::from_secs(300)));
        assert_eq!(e.retry_after(), Some(Duration::from_secs(300)));
        assert_eq!(
            e.to_string(),
            "ошибка сервера (HTTP 429, rate_limit_exceeded): Too many requests"
        );
        assert_eq!(limited(None).retry_after(), None);
        // Zero and a wait longer than a day are not a wait a person can be told about.
        assert_eq!(limited(Some(Duration::ZERO)).retry_after(), None);
        assert_eq!(
            limited(Some(Duration::from_secs(86_400))).retry_after(),
            Some(Duration::from_secs(86_400))
        );
        assert_eq!(
            limited(Some(Duration::from_secs(86_401))).retry_after(),
            None
        );
        let file = ApiError::Attachment {
            details: AttachmentFailure {
                attachment_uuid: "00000000-0000-4000-8000-000000000001".into(),
                status: AttachmentStatus::Ready,
            },
            source: Box::new(limited(Some(Duration::from_secs(7)))),
        };
        assert_eq!(file.retry_after(), Some(Duration::from_secs(7)));
    }
}
