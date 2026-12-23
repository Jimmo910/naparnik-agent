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
        if let Some(text) = self.workmate_message(call).await {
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
    /// skill variable) is printed and nothing is sent: `None`.
    pub(super) async fn workmate_message(&self, call: &Invocation) -> Option<String> {
        match crate::workmate::message(
            &self.session.workmate,
            &self.session.handle.skill_tools,
            call,
        )
        .await
        {
            Ok(message) => {
                for warning in &message.warnings {
                    eprintln!("{} {}", text::WORKMATE_WARNING, sanitize(warning));
                }
                println!("  {}", sanitize(&message.first_line));
                Some(message.text)
            }
            Err(e) => {
                eprintln!("{}: {e}", text::ERROR);
                None
            }
        }
    }
}
