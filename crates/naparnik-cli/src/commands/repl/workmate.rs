//! `.workmate` commands and skills in the line dialogue: expanded (the `!tool(...)` calls of a
//! skill run first), shown by the first line of the expansion, then sent as one ordinary turn.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::workmate::Invocation;

use super::Repl;
use crate::text;

impl Repl {
    /// `/name args` of a `.workmate` command or skill.
    pub(super) async fn workmate(&mut self, call: &Invocation) -> anyhow::Result<()> {
        if let Some(text) = self.workmate_message(call).await? {
            self.send(Op::UserInput { text })?;
            self.wait(|e| {
                matches!(
                    e,
                    Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
                )
            })
            .await?;
        }
        Ok(())
    }

    /// The message of `call`; its first line and the warnings are printed. An error (a missing
    /// skill variable, a server that does not answer) is printed and nothing is sent: `None`, as
    /// after Ctrl+C.
    pub(super) async fn workmate_message(
        &mut self,
        call: &Invocation,
    ) -> std::io::Result<Option<String>> {
        let tools = &self.session.handle.skill_tools;
        let message = crate::workmate::message(&self.session.workmate, tools, call);
        let message = tokio::select! {
            message = message => message,
            () = self.term.interrupts.next() => {
                self.term.lines.notice(text::INTERRUPTED)?;
                return Ok(None);
            }
        };
        match message {
            Ok(message) => {
                for warning in &message.warnings {
                    self.term.lines.notice(&format!(
                        "{} {}",
                        text::WORKMATE_WARNING,
                        sanitize(warning)
                    ))?;
                }
                self.term
                    .lines
                    .say(&format!("  {}", sanitize(&message.first_line)))?;
                Ok(Some(message.text))
            }
            Err(e) => {
                self.term.lines.error(e)?;
                Ok(None)
            }
        }
    }
}
