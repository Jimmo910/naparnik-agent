//! Client for the 1C:Naparnik public API (`https://code.1c.ai/public/v1`).
//!
//! - [`SseDecoder`]: bytes of the `text/event-stream` body -> [`Packet`]s; survives any split.
//! - [`MessageAssembler`]: packets -> [`StreamEvent`]s (deltas, final messages, echoes, progress).
//! - [`ApiError`] / [`ErrorKind`]: server and transport errors; [`ApiKey`]: the key that never prints.
//!
//! The wire format is described in `docs/NAPARNIK_API.md`; the synthetic streams in
//! `tests/fixtures/` follow it with invented identifiers and texts.

mod assembler;
mod base_url;
mod client;
mod diagnostics;
mod error;
mod key;
mod packet;
mod sse;
mod text;
mod types;

pub use assembler::{
    AssistantMessage, EchoRole, FinishReason, MessageAssembler, StreamEvent, ToolCall,
};
/// DNS resolver types for [`ClientBuilder::dns_resolver`] (re-exported from `reqwest`).
pub use reqwest::dns;

pub use client::attachments::{
    Attachment, AttachmentKind, AttachmentRef, AttachmentStatus, UploadError, attachment_filename,
    attachment_size_limit,
};
pub use client::{
    Client, ClientBuilder, DEFAULT_BASE_URL, EventStream, ProxyFn, RetryPolicy, SleepFn,
};
pub use diagnostics::Diagnostics;
pub use error::{
    ApiError, AttachmentErrorCode, AttachmentFailure, BuildError, ErrorKind, RateLimit,
    TimeoutKind, render_error_value,
};
pub use key::{ApiKey, KeyError};
pub use packet::{
    FunctionChunk, Packet, PacketContent, PacketDetails, PacketView, ToolCallChunk, Usage,
};
pub use sse::{DecodeError, SseDecoder};
pub use types::{
    Budget, BudgetLimit, BudgetLimits, ClientTool, CompactStatus, ContextTokens, Conversation,
    ConversationList, ConversationMessage, ConversationParams, ConversationSummary,
    CreatedConversation, OutgoingContent, OutgoingMessage, Role, ToolContent, ToolStatus,
};

/// The version of this build, the same wherever the program names it (screen, `--version`, `/status`,
/// journal, user agent, MCP client): what `scripts/release-version.sh` counted, or the one of `Cargo.toml`
/// (`…-dev`) in a plain `cargo build`. `build.rs` of naparnik-cli reads the same variable.
pub const VERSION: &str = match option_env!("NAPARNIK_RELEASE_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Construct the workspace's existing ring provider without installing a process default.
#[doc(hidden)]
// Rustls deprecated this factory in 0.23.48 because ring has no post-quantum key exchange.
// Keep the workspace's existing ring policy: the API's reqwest 0.12 uses ring, and
// the dependency policy does not permit AWS-LC. Localize that compatibility choice here.
#[allow(deprecated)]
pub fn workspace_ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}
