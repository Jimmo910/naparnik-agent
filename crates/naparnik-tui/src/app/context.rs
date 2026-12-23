//! The numbers events bring to the status line: tokens of the turn, context filling and the
//! limits of the key; `/context` keeps the last answer's numbers itself ([`App::handle`] passes
//! every event to [`naparnik_core::context_report::LastUsage::track`]) and asks the host for the
//! report.

use naparnik_core::config::StatusPart;
use naparnik_core::limit_growth;
use naparnik_core::protocol::Event;

use super::{App, StatusInfo};

impl StatusInfo {
    /// What follows the figure of `part` in the status line: how much that limit grew.
    pub(super) fn grown(&self, part: StatusPart) -> String {
        limit_growth::note(match part {
            StatusPart::FiveHours => self.sliding_5h_growth,
            StatusPart::Week => self.weekly_growth,
            _ => None,
        })
    }
}

impl App {
    /// [`Event::Usage`]: the completion tokens add up for the turn; the context filling of the
    /// status line.
    pub(super) fn on_usage(&mut self, event: &Event) {
        let Event::Usage {
            completion_tokens,
            context_tokens,
            max_context,
            ..
        } = *event
        else {
            return;
        };
        self.status.turn_tokens = self.status.turn_tokens.saturating_add(completion_tokens);
        if max_context > 0 {
            #[allow(clippy::cast_precision_loss)]
            let percent = context_tokens as f64 * 100.0 / max_context as f64;
            self.status.context_percent = Some(percent);
        }
    }

    /// [`Event::Budget`]: the limits of the key and how much they grew.
    pub(super) fn on_budget(&mut self, event: &Event) {
        let Event::Budget {
            sliding_5h_percent,
            weekly_percent,
            sliding_5h_growth,
            weekly_growth,
        } = *event
        else {
            return;
        };
        self.status.sliding_5h_percent = Some(sliding_5h_percent);
        self.status.weekly_percent = Some(weekly_percent);
        self.status.sliding_5h_growth = sliding_5h_growth;
        self.status.weekly_growth = weekly_growth;
    }
}
