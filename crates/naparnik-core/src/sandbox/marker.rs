//! One process marker warning for startup, commands, agents and MCP servers.

use std::sync::{Mutex, PoisonError};

use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

use crate::protocol::Event;

#[derive(Debug, Default)]
pub struct MarkerWarning(Mutex<Delivery>);

#[derive(Debug, Default)]
struct Delivery {
    session: Option<WeakUnboundedSender<Event>>,
    sent: bool,
}

impl MarkerWarning {
    /// The top-level session owns the display, including for commands in agent copies.
    pub fn session(&self, events: &UnboundedSender<Event>) {
        let mut delivery = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        delivery.session = Some(events.downgrade());
    }

    /// Use the caller's output until the first session opens.
    pub fn report(&self, message: String, startup: impl FnOnce(String) -> bool) {
        let mut delivery = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if delivery.sent {
            return;
        }
        delivery.sent = match &delivery.session {
            Some(session) => session
                .upgrade()
                .is_some_and(|tx| tx.send(Event::Warning { message }).is_ok()),
            None => startup(message),
        };
    }
}
