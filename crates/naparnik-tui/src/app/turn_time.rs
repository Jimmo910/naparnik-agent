//! How long the running turn has taken, without the time it waited for the user.

use std::time::{Duration, Instant};

use super::App;

impl App {
    pub fn is_busy(&self) -> bool {
        self.turn.is_some()
    }

    /// Starts or stops the turn's wait for the user: it waits while a dialog is open. `now` is the
    /// time of the input just handled (`None`: no clock yet; the next input catches up).
    pub(super) fn track_waiting(&mut self, now: Option<Instant>) {
        let open = self.approval.is_some();
        let (Some(turn), Some(now)) = (&mut self.turn, now) else {
            return;
        };
        match (open, turn.waiting_since) {
            (true, None) => turn.waiting_since = Some(now),
            (false, Some(since)) => {
                turn.waiting_since = None;
                turn.waited = turn
                    .waited
                    .saturating_add(now.saturating_duration_since(since));
            }
            _ => {}
        }
    }

    /// `true` while a running turn waits for the user's answer to a dialog.
    pub fn is_waiting(&self) -> bool {
        self.turn.is_some() && self.approval.is_some()
    }

    /// The model's time of the running turn, by the app's clock: from its start without the
    /// time it waited for the user's answers (an open dialog stops it).
    pub fn turn_elapsed(&self) -> Option<Duration> {
        let turn = self.turn?;
        let started = turn.started?;
        let now = match turn.waiting_since {
            Some(since) => since,
            None => self.last_tick?,
        };
        Some(
            now.saturating_duration_since(started)
                .saturating_sub(turn.waited),
        )
    }
}
