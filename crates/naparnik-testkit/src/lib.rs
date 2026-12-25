//! Test helpers: a scripted mock HTTP server ([`MockServer`]), a scripted engine backend
//! ([`ScriptedBackend`]), an SSE stream builder ([`SseBuilder`]), the synthetic server streams
//! ([`fixtures`]), scripted MCP servers ([`mcp`]) and one that wants a sign-in ([`oauth`]).
//!
//! The mock runs on its own thread with its own runtime, so it works from `#[tokio::test]` and from
//! plain `#[test]` functions that start the `naparnik` binary.

// Test infrastructure, never linked into the program: a broken scenario fails the test loudly.
#![allow(clippy::panic)]

mod backend;
#[cfg(windows)]
mod console;
pub mod fixtures;
mod left_copy;
mod links;
pub mod mcp;
mod mock;
pub mod oauth;
mod process;
mod sse;
pub mod text;

pub use backend::{BackendCall, ScriptedBackend, ScriptedStream};
#[cfg(windows)]
pub use console::check_console_is_left_alone;
pub use left_copy::leave_copy;
pub use links::link_dir;
pub use mock::{Expectation, MockResponse, MockServer, RecordedRequest};
#[cfg(unix)]
pub use process::write_executable;
pub use process::{is_gone, running_pid, wait_until_gone};
pub use sse::{SseBuilder, split_every};
