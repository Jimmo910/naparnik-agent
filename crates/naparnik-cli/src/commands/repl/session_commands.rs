//! `/new`, `/btw`, `/rename`, `/fork`, `/export` and `/copy` of the line dialogue.

use std::io::IsTerminal as _;

use naparnik_core::config::SystemEnv;
use naparnik_core::loops::RunOutcome;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::{self, Command, CopyWhat};
use naparnik_tui::host::Copied;

use super::Repl;
use super::switch::{open_for_switch, until_interrupt};
use crate::clipboard;
use crate::journal_commands::{self, Export};
use crate::text;

impl Repl {
    pub(super) async fn session_command(&mut self, command: Command) -> anyhow::Result<()> {
        match command {
            Command::Rename(title) if title.is_empty() => println!("{}", slash::RENAME_USAGE),
            Command::Rename(title) => {
                self.send(Op::Rename { title })?;
                self.wait(|e| matches!(e, Event::Notice { .. })).await?;
            }
            Command::Fork => self.fork().await?,
            Command::Export(file) => self.export(&file).await,
            Command::Copy(Some(what)) => self.copy(what).await?,
            Command::Copy(None) => println!("{}", slash::COPY_USAGE),
            _ => {}
        }
        Ok(())
    }

    pub(super) fn new_conversation(&mut self) -> anyhow::Result<()> {
        self.stop_background();
        self.stop_goal();
        self.send(Op::NewConversation)?;
        self.conversation = None;
        super::signals::clear_context(&mut self.status);
        self.usage = None;
        println!("{}", text::REPL_NEW);
        Ok(())
    }

    /// `/btw`: the engine answers it as a turn.
    pub(super) async fn btw(&mut self, question: String) -> anyhow::Result<()> {
        if question.is_empty() {
            println!("{}", slash::BTW_USAGE);
            return Ok(());
        }
        self.send(Op::Btw { text: question })?;
        self.wait(|e| RunOutcome::of(e).is_some()).await?;
        Ok(())
    }

    /// Switches to a new branch of this session.
    async fn fork(&mut self) -> anyhow::Result<()> {
        let journal = self.session.journal();
        let forking = journal_commands::fork(&self.ctx.dirs.data, &journal);
        let Some(result) = until_interrupt(&mut self.term.interrupts, forking).await else {
            return Ok(());
        };
        let forked = match result {
            Ok(forked) => forked,
            Err(e) => {
                eprintln!("{}: {e}", text::ERROR);
                return Ok(());
            }
        };
        self.retention.protect(&forked.session_id);
        let Some(locked) = open_for_switch(&mut self.term.interrupts, &forked.path).await else {
            return Ok(());
        };
        println!("{}", forked.note);
        // The branch goes on in the mode this session is in now.
        let asked = self.setup.mode;
        self.setup.mode = Some(self.mode);
        let switched = self.switch(locked).await;
        self.setup.mode = asked;
        switched
    }

    async fn export(&mut self, file: &str) {
        let what = Export {
            file,
            cwd: &self.ctx.cwd,
            project_root: &self.ctx.config.project_root,
        };
        let guard = self.session.handle.policy.borrow().guard().clone();
        match journal_commands::export(&self.session.journal(), what, &guard).await {
            Ok(line) => println!("{line}"),
            Err(e) => eprintln!("{}: {e}", text::ERROR),
        }
    }

    async fn copy(&mut self, what: CopyWhat) -> anyhow::Result<()> {
        let journal = self.session.journal();
        let (content, warning) = match journal_commands::copy_text(&journal, what).await {
            Ok(found) => found,
            Err(e) => {
                println!("{e}");
                return Ok(());
            }
        };
        let copied = clipboard::copy(&SystemEnv, content).await;
        let terminal = std::io::stdout().is_terminal();
        let (sequence, line) = copy_result(copied, terminal, warning.as_deref());
        if let Some(content) = sequence {
            naparnik_tui::terminal::terminal_copy(&content)?;
        }
        println!("{line}");
        Ok(())
    }
}

/// The text to hand to the terminal (OSC 52; only when stdout is one) and what to print; the
/// warning about the text only when it went somewhere.
fn copy_result(copied: Copied, terminal: bool, warning: Option<&str>) -> (Option<String>, String) {
    let taken = |line| journal_commands::with_warning(line, warning);
    match copied {
        Copied::Done => (None, taken(text::COPY_DONE)),
        Copied::ByTerminal(content) if terminal => (Some(content), taken(text::COPY_TERMINAL)),
        Copied::ByTerminal(_) => {
            let why = text::NO_CLIPBOARD;
            (None, format!("{}: {why}", text::COPY_FAILED))
        }
        Copied::Failed(why) => (None, format!("{}: {why}", text::COPY_FAILED)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_terminal_takes_the_text_only_when_it_is_one() {
        let by_terminal = || Copied::ByTerminal("код".to_owned());
        assert_eq!(
            copy_result(by_terminal(), true, None),
            (Some("код".to_owned()), text::COPY_TERMINAL.to_owned())
        );
        let (sequence, line) = copy_result(by_terminal(), false, Some("знаки"));
        assert_eq!(sequence, None);
        assert!(line.starts_with(text::COPY_FAILED), "{line}");
        assert!(!line.contains("знаки"), "{line}");
        let done = copy_result(Copied::Done, false, None);
        assert_eq!(done, (None, text::COPY_DONE.to_owned()));
        let (_, line) = copy_result(Copied::Done, false, Some("знаки"));
        assert_eq!(line, format!("{}\nзнаки", text::COPY_DONE));
        let (_, line) = copy_result(by_terminal(), true, Some("знаки"));
        assert_eq!(line, format!("{}\nзнаки", text::COPY_TERMINAL));
    }
}
