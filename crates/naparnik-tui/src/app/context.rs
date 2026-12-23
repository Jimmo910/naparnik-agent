//! The token numbers of the answers: the status line (tokens of the turn, context filling);
//! `/context` keeps the last answer's numbers itself ([`App::handle`] passes every event to
//! [`naparnik_core::context_report::LastUsage::track`]) and asks the host for the report.

use naparnik_core::protocol::Event;

use super::App;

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
}
