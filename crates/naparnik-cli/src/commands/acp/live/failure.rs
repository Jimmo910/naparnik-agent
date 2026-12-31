//! Reporting the end of a failed prompt to the editor.

use naparnik_api::{ErrorKind, RateLimit};
use naparnik_core::display::sanitize;

use super::super::rpc::{AUTH_REQUIRED, Failure, INTERNAL_ERROR};
use super::Live;
use crate::errors;

impl Live {
    pub(super) fn failed(&mut self, kind: ErrorKind, message: &str, limit: Option<&RateLimit>) {
        self.close_calls();
        let message =
            errors::describe_with_hint(kind, message, limit, Some(&self.ctx.network_hint()));
        let message = sanitize(&message).into_owned();
        match self.turn.take_if(|turn| !turn.cancelled) {
            Some(turn) => {
                let code = if kind == ErrorKind::Unauthorized {
                    AUTH_REQUIRED
                } else {
                    INTERNAL_ERROR
                };
                self.peer.fail(&turn.request, &Failure::new(code, message));
            }
            None if self.turn.is_some() => self.end("cancelled"),
            None => self.note(message),
        }
    }
}
