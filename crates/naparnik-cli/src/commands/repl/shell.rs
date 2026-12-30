//! `!command` in the line dialogue: the engine runs it without a question
//! ([`Op::UserCommand`]); its whole result is printed.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::shell_command;

use super::Repl;
use crate::text;

impl Repl {
    pub(super) async fn shell(&mut self, input: &str) -> anyhow::Result<()> {
        let command = shell_command(input).unwrap_or_default();
        if command.is_empty() {
            self.term.lines.say(text::REPL_SHELL_EMPTY)?;
            return Ok(());
        }
        self.send(Op::UserCommand {
            command: command.to_owned(),
        })?;
        let result = self
            .wait(|e| matches!(e, Event::ToolCallFinished { .. }))
            .await?;
        if let Event::ToolCallFinished { output_preview, .. } = result {
            for line in output_preview.lines() {
                // As a terminal shows a progress bar: what follows the last `\r`.
                let shown = line.rsplit('\r').next().unwrap_or_default();
                self.term.lines.say(&sanitize(shown))?;
            }
        }
        self.wait(|e| {
            matches!(
                e,
                Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
            )
        })
        .await?;
        Ok(())
    }
}
