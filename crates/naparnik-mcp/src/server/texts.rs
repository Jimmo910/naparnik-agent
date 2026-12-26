//! What is said about a server: texts without its secrets, its own words cut to one safe line, and why
//! a call cannot be made.

use std::fmt::Display;
use std::sync::PoisonError;

use naparnik_core::config::McpTransport;
use naparnik_core::display::sanitize;

use super::{Conn, MAX_RESTARTS, Server};
use crate::launch::Problem;
use crate::line::MAX_SAID_CHARS;
use crate::{model_text, text};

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
        Some(self.unavailable(model_text::CALL_LOST, text::CALL_LOST))
    }

    /// A descendant may keep the pipes open after the server exits. Check only after a timeout:
    /// a launcher can exit while the server it started keeps answering.
    pub(crate) async fn check_after_timeout(&self, connection: usize) {
        if !matches!(self.config.transport, McpTransport::Stdio { .. }) {
            return;
        }
        let mut conn = self.conn.lock().await;
        if matches!(&*conn, Conn::Live(live) if live.id == connection) && self.child_exited() {
            self.mark_down(&mut conn);
        }
    }

    fn child_exited(&self) -> bool {
        let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        slot.guard
            .as_mut()
            .is_some_and(|guard| matches!(guard.child.try_wait(), Ok(Some(_))))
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
