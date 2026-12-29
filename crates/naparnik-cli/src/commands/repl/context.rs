//! `/context [all]` in the line dialogue: the report of `naparnik_core::context_report` with the
//! numbers of the last answer the dialogue saw (no request to the server).

use naparnik_core::slash::{CONTEXT_USAGE, View};

use super::Repl;

impl Repl {
    /// `None`: an unknown argument.
    pub(super) async fn context(&self, view: Option<View>) -> std::io::Result<()> {
        let Some(view) = view else {
            return self.term.lines.say(CONTEXT_USAGE);
        };
        let report = self
            .session
            .context
            .report(self.usage, view == View::All)
            .await;
        self.term.lines.say(&report)
    }
}
