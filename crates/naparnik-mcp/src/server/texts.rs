//! What is said about a server: texts without its secrets, its own words cut to one safe line, and why
//! a call cannot be made.

use std::fmt::Display;
use std::sync::PoisonError;
use std::time::Duration;

use naparnik_core::config::McpTransport;
use naparnik_core::display::sanitize;
use rmcp::model::{ClientRequest, PingRequest};
use rmcp::service::ServiceError;

use super::{Conn, MAX_RESTARTS, Server};
use crate::launch::Problem;
use crate::line::MAX_SAID_CHARS;
use crate::{model_text, text};

const PING_LIMIT: Duration = Duration::from_secs(2);

impl Server {
    /// After a failed call: `(model, screen)` if the connection is gone. The server counts as crashed
    /// then, unless it was disconnected because the sign-in is over.
    pub(crate) async fn why_lost(&self) -> Option<(String, String)> {
        let mut conn = self.conn.lock().await;
        match &*conn {
            Conn::Live(live) if live.is_closed() => self.mark_down(&mut conn),
            Conn::Down { .. } | Conn::Due { .. } => {}
            Conn::Idle => {
                let name = self.name();
                return Some((model_text::signed_out(name), text::signed_out(name)));
            }
            _ => return None,
        }
        Some(self.call_lost())
    }

    /// An exited launcher may have left a working server on the pipes. Only a failed probe
    /// of the same connection turns a timeout into a crash.
    pub(crate) async fn check_after_timeout(&self, connection: usize) -> Option<(String, String)> {
        if !matches!(self.config.transport, McpTransport::Stdio { .. }) {
            return None;
        }
        let peer = {
            let conn = self.conn.lock().await;
            match &*conn {
                Conn::Live(live) if live.id == connection => {
                    if !self.child_exited() {
                        return None;
                    }
                    live.peer()
                }
                _ => return Some(self.lost_reply()),
            }
        };
        // Release the connection lock before waiting. Even "method not found" is a reply.
        let ping = ClientRequest::PingRequest(PingRequest::default());
        let reply = tokio::time::timeout(PING_LIMIT, peer.send_request(ping)).await;
        let mut conn = self.conn.lock().await;
        if !matches!(&*conn, Conn::Live(live) if live.id == connection) {
            return Some(self.lost_reply());
        }
        if matches!(reply, Ok(Ok(_) | Err(ServiceError::McpError(_)))) {
            return None;
        }
        self.mark_down(&mut conn);
        Some(self.call_lost())
    }

    /// Another call may already have restarted the server.
    pub(crate) fn lost_reply(&self) -> (String, String) {
        let name = self.name();
        (model_text::lost_reply(name), text::lost_reply(name))
    }

    fn call_lost(&self) -> (String, String) {
        self.unavailable(model_text::CALL_LOST, text::CALL_LOST)
    }

    fn child_exited(&self) -> bool {
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(guard) = &mut slot.guard else {
            return false;
        };
        // A Windows job can still be running after its original process has exited.
        #[cfg(windows)]
        let status = guard.child.inner_mut().try_wait();
        #[cfg(unix)]
        let status = {
            use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
            // Keep the launcher unreaped so its PID cannot be reused while the guard
            // can still signal the process group or the child.
            let Some(pid) = guard
                .child
                .id()
                .and_then(|id| i32::try_from(id).ok())
                .and_then(Pid::from_raw)
            else {
                return false;
            };
            let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
            waitid(WaitId::Pid(pid), options)
        };
        matches!(status, Ok(Some(_)))
    }

    /// `message` with every remembered secret value replaced by `***`.
    pub(crate) fn redact(&self, message: &str) -> String {
        self.secrets.redact(message)
    }

    /// `message` of the program for a state or a warning: secrets masked, control characters escaped.
    /// What the server wrote in it is [`Self::said`] already.
    pub(crate) fn clean(&self, message: &str) -> String {
        sanitize(&self.redact(message)).into_owned()
    }

    /// An error text of the server for a state, a warning or the model: one short line, secrets masked,
    /// control characters (ESC, BEL, bidi, ...) escaped.
    pub(crate) fn said(&self, error: &impl Display) -> String {
        self.said_within(error, MAX_SAID_CHARS)
    }

    /// [`Self::said`] with another limit of characters.
    pub(crate) fn said_within(&self, error: &impl Display, max: usize) -> String {
        self.secrets.said(&error.to_string(), max)
    }

    /// Why a call cannot be made: down, and after the last restart also that it stays down;
    /// `(model, screen)`.
    pub(crate) fn down_texts(&self) -> (String, String) {
        if self.wants_sign_in() {
            let problem = Problem::sign_in(self.name());
            return (problem.model, problem.screen);
        }
        self.unavailable(model_text::SERVER_DOWN, text::SERVER_DOWN)
    }

    fn unavailable(&self, model: &str, screen: &str) -> (String, String) {
        let mut model = format!("{} {}: {model}", model_text::SERVER, self.name());
        let mut screen = format!("{} {}: {screen}", text::SERVER, self.name());
        if self.restarts_used_up() {
            model.push_str("; ");
            model.push_str(&model_text::restart_limit(MAX_RESTARTS));
            screen.push_str("; ");
            screen.push_str(&restart_limit_text());
        }
        (model, screen)
    }
}

/// The state text of a server that crashed after its last restart.
pub(super) fn restart_limit_text() -> String {
    format!(
        "{} {MAX_RESTARTS} {}",
        text::RESTART_LIMIT,
        text::RESTART_LIMIT_END
    )
}
