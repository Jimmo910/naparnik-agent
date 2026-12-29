//! `/memory [text]`, `/add-dir DIR` and `/tools` in the line dialogue.

use std::path::PathBuf;

use naparnik_core::protocol::{Event, Op};
use naparnik_core::rules::ADD_DIR_USAGE;

use super::Repl;
use crate::commands::tui_host::tools_text;
use crate::text;

impl Repl {
    pub(super) fn memory(&self, words: &str) -> std::io::Result<()> {
        let rules = &self.session.rules;
        if words.is_empty() {
            return self.term.lines.say(&rules.files().report);
        }
        match rules.remember(words) {
            Ok(answer) => self.term.lines.say(&answer),
            Err(why) => self.term.lines.error(why),
        }
    }

    /// The engine tells how it went.
    pub(super) async fn add_dir(&mut self, dir: String) -> anyhow::Result<()> {
        if dir.is_empty() {
            self.term.lines.say(ADD_DIR_USAGE)?;
            return Ok(());
        }
        let path = PathBuf::from(dir);
        self.send(Op::AddDir { path })?;
        self.wait(|e| matches!(e, Event::Notice { .. } | Event::Warning { .. }))
            .await?;
        Ok(())
    }

    pub(super) fn tools(&self) -> std::io::Result<()> {
        let server = &self.ctx.config.settings.server_tools.auto_accept;
        self.term
            .lines
            .say(&tools_text(&self.session.tool_names(), server))
    }
}
