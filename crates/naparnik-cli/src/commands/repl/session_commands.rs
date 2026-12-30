//! `/new`, `/btw`, `/rename`, `/fork`, `/export` and `/copy` of the line dialogue.

use std::io::{self, IsTerminal as _, Write};

use naparnik_core::config::SystemEnv;
use naparnik_core::loops::RunOutcome;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::{self, Command, CopyWhat};
use naparnik_tui::host::Copied;

use super::Repl;
use super::switch::{open_for_switch, until_interrupt};
use crate::clipboard;
use crate::journal_commands::{self, Export};
use crate::signals::Interrupts;
use crate::text;

/// Report the saved branch even if opening it fails or is interrupted.
async fn wait_for_fork(
    interrupts: &mut Interrupts,
    copying: impl Future<Output = Result<journal_commands::Forked, String>>,
    mut out: impl Write,
    mut err: impl Write,
) -> io::Result<Option<journal_commands::Forked>> {
    match until_interrupt(interrupts, copying, &mut err).await? {
        Some(Ok(branch)) => {
            writeln!(out, "{}", branch.note)?;
            return Ok(Some(branch));
        }
        Some(Err(e)) => writeln!(err, "{}: {e}", text::ERROR)?,
        None => writeln!(out, "{}", text::REPL_FORK_INTERRUPTED)?,
    }
    Ok(None)
}

impl Repl {
    pub(super) async fn session_command(&mut self, command: Command) -> anyhow::Result<()> {
        match command {
            Command::Rename(title) if title.is_empty() => {
                self.term.lines.say(slash::RENAME_USAGE)?
            }
            Command::Rename(title) => {
                self.send(Op::Rename { title })?;
                self.wait(|e| matches!(e, Event::Notice { .. })).await?;
            }
            Command::Fork => self.fork().await?,
            Command::Export(file) => self.export(&file).await?,
            Command::Copy(Some(what)) => self.copy(what).await?,
            Command::Copy(None) => self.term.lines.say(slash::COPY_USAGE)?,
            _ => {}
        }
        Ok(())
    }

    pub(super) fn new_conversation(&mut self) -> anyhow::Result<()> {
        self.stop_background()?;
        self.stop_goal()?;
        self.send(Op::NewConversation)?;
        self.conversation = None;
        super::signals::clear_context(&mut self.status);
        self.usage = None;
        self.term.lines.say(text::REPL_NEW)?;
        Ok(())
    }

    /// `/btw`: the engine answers it as a turn.
    pub(super) async fn btw(&mut self, question: String) -> anyhow::Result<()> {
        if question.is_empty() {
            self.term.lines.say(slash::BTW_USAGE)?;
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
        let out = self.term.lines.output(io::stdout());
        let mut err = self.term.lines.output(io::stderr());
        let copying = wait_for_fork(&mut self.term.interrupts, forking, out, &mut err);
        let Some(forked) = copying.await? else {
            return Ok(());
        };
        self.retention.protect(&forked.session_id);
        let Some(locked) = open_for_switch(&mut self.term.interrupts, &forked.path, err).await?
        else {
            return Ok(());
        };
        // The branch goes on in the mode this session is in now.
        let asked = self.setup.mode;
        self.setup.mode = Some(self.mode);
        let switched = self.switch(locked).await;
        self.setup.mode = asked;
        switched
    }

    async fn export(&mut self, file: &str) -> io::Result<()> {
        let what = Export {
            file,
            cwd: &self.ctx.cwd,
            project_root: &self.ctx.config.project_root,
        };
        let guard = self.session.handle.policy.borrow().guard().clone();
        match journal_commands::export(&self.session.journal(), what, &guard).await {
            Ok(line) => self.term.lines.say(&line),
            Err(e) => self.term.lines.error(e),
        }
    }

    async fn copy(&mut self, what: CopyWhat) -> anyhow::Result<()> {
        let journal = self.session.journal();
        let (content, warning) = match journal_commands::copy_text(&journal, what).await {
            Ok(found) => found,
            Err(e) => {
                self.term.lines.say(&e)?;
                return Ok(());
            }
        };
        let copied = clipboard::copy(&SystemEnv, content).await;
        let terminal = std::io::stdout().is_terminal();
        let (sequence, line) = copy_result(copied, terminal, warning.as_deref());
        if let Some(content) = sequence {
            naparnik_tui::terminal::terminal_copy(&content)?;
        }
        self.term.lines.say(&line)?;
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

    #[tokio::test]
    async fn fork_reports_the_branch_before_open_and_explains_an_interrupted_copy() {
        let mut interrupts = crate::signals::Interrupts::new().unwrap();
        let keys = interrupts.keyboard();
        let mut notices = Vec::new();
        let branch = journal_commands::Forked {
            session_id: "branch".into(),
            path: "branch.jsonl".into(),
            note: "saved branch".into(),
        };
        let ready = std::future::ready(Ok(branch));
        let mut errors = Vec::new();
        let saved = wait_for_fork(&mut interrupts, ready, &mut notices, &mut errors)
            .await
            .unwrap();
        assert!(saved.is_some());
        assert_eq!(notices, b"saved branch\n");
        assert!(errors.is_empty());
        keys.send(()).unwrap();
        let pending = std::future::pending();
        let stopped = wait_for_fork(&mut interrupts, pending, &mut notices, &mut errors)
            .await
            .unwrap();
        assert!(stopped.is_none());
        assert!(String::from_utf8(notices).unwrap().contains("/resume"));
        assert!(
            String::from_utf8(errors)
                .unwrap()
                .contains(text::INTERRUPTED)
        );
    }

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
