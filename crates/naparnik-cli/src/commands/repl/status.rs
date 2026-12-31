//! `/status [all]` and `/agents` in the line dialogue.

use std::io::IsTerminal as _;

use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::{AGENTS_USAGE, AgentsCommand, STATUS_USAGE, View};
use naparnik_tui::host::StatusSnapshot;

use super::{Repl, now};
use crate::commands::budget;
use crate::errors::describe_api_error_at;
use crate::status::StatusFacts;

/// The columns to print in. Lines for a file or another program are not wrapped.
fn width() -> u16 {
    const USUAL: u16 = 80;
    if std::io::stdout().is_terminal() {
        naparnik_tui::terminal::columns().unwrap_or(USUAL)
    } else {
        u16::MAX
    }
}

impl Repl {
    pub(super) async fn show_reset_time(&mut self, event: &Event) -> std::io::Result<()> {
        if let Event::Error { kind, message, .. } = event
            && budget::wants_reset_time(*kind, message)
        {
            tokio::select! {
                biased;
                () = self.term.interrupts.next() => self.interrupting = true,
                note = budget::reset_note(&self.session.client) => {
                    if let Some(note) = note {
                        self.term.lines.notice(&note)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// `None`: an unknown argument.
    pub(super) async fn status(&mut self, view: Option<View>) -> std::io::Result<()> {
        let Some(view) = view else {
            return self.term.lines.say(STATUS_USAGE);
        };
        let snapshot = StatusSnapshot {
            session_id: None,
            conversation: self.conversation.clone(),
            context_percent: self.status.and_then(|(context, _, _)| context),
            mode: self.mode,
            loops: self.loops.view(now()),
            all: view == View::All,
            width: width(),
        };
        let facts = StatusFacts::new(&self.ctx, &self.session);
        let (report, reading) = facts.report(&snapshot).await;
        self.term.lines.say(&report)?;
        if let Some(budget) = reading
            && let Err(e) = self.update_budget(budget).await
        {
            self.term.lines.error(e)?;
        }
        Ok(())
    }

    pub(super) async fn read_budget(&mut self) -> anyhow::Result<()> {
        use std::io::Write as _;

        match self.session.client.budget().await {
            Ok(b) => {
                let mut out = self.term.lines.output(std::io::stdout());
                out.write_all(budget::render(&b).as_bytes())?;
                self.update_budget(b).await?;
            }
            Err(e) => {
                let reason = describe_api_error_at(&e, self.session.client.base_url());
                self.term.lines.error(reason)?;
            }
        }
        Ok(())
    }

    /// Wait for the reading before the next command can start a loop.
    async fn update_budget(&mut self, budget: naparnik_api::Budget) -> anyhow::Result<()> {
        self.send(Op::BudgetRead(budget))?;
        self.wait(|e| matches!(e, Event::Status { .. })).await?;
        Ok(())
    }

    /// `None`: an unknown argument.
    pub(super) async fn agents(&mut self, command: Option<AgentsCommand>) -> anyhow::Result<()> {
        match command {
            None => self.term.lines.say(AGENTS_USAGE)?,
            Some(AgentsCommand::Show) => {
                self.term
                    .lines
                    .say(&StatusFacts::new(&self.ctx, &self.session).agents())?;
            }
            Some(AgentsCommand::Run(text)) => self.send_message(text).await?,
            Some(AgentsCommand::NoAgent(why)) => self.term.lines.say(&why)?,
            Some(AgentsCommand::Ask) => {
                self.send(Op::AgentsAsk)?;
                self.wait(|e| matches!(e, Event::Notice { .. } | Event::Warning { .. }))
                    .await?;
            }
        }
        Ok(())
    }
}
