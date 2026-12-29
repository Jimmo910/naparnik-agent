//! `/loop` in the line dialogue: drives the shared scheduler ([`naparnik_core::loops`]).
//!
//! The prompt waits for a line, Ctrl+C or the scheduler's next due time, whichever comes first
//! (a typed line wins a tie); a due run starts only at an empty prompt, never inside a `\`
//! continuation or a question. With piped stdin the end of input ends the dialogue as before:
//! loops do not keep it alive. Creating a loop runs it at once. The goal of `/goal` is a loop of the
//! same scheduler: its next turn is due as soon as the last one ended.

use std::time::Instant;

use naparnik_core::display::sanitize;
use naparnik_core::loops::{
    GoalCommand, LoopCommand, LoopLimits, RunOutcome, Scheduler, StopReason, created_text,
    over_budget,
};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::{Command, Input, parse_input_with};

use super::{Repl, now};
use crate::commands::budget;
use crate::context::Context;
use crate::session::Session;

/// The loops of `session` (a new session starts without any).
pub(super) fn scheduler(ctx: &Context, session: &Session) -> Scheduler {
    Scheduler::new(
        LoopLimits::from(&ctx.config.settings.loops),
        session.loop_pace.clone(),
    )
}

/// Returns at `due`; never without one. Not a timer of the async runtime: those stop while a task
/// blocks the worker that polls them (see `ticker.rs` of the TUI): the likely reason, not a proven
/// one, why the next turn of a goal once did not start. A time that has come needs no timer, a later one is waited for on a thread, which
/// ends when this future is dropped.
pub(super) async fn sleep_until(due: Option<Instant>) {
    let Some(due) = due else {
        return std::future::pending().await;
    };
    let left = due.saturating_duration_since(now());
    if left.is_zero() {
        return;
    }
    let (come, wait) = tokio::sync::oneshot::channel();
    let (_dropped, given_up) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let _ = given_up.recv_timeout(left);
        let _ = come.send(());
    });
    let _ = wait.await;
}

impl Repl {
    pub(super) async fn loop_command(&mut self, command: LoopCommand) -> anyhow::Result<()> {
        match command {
            LoopCommand::List => self.term.lines.say(&self.loops.list_text(now()))?,
            LoopCommand::Stop(target) => match self.loops.stop(target) {
                Ok(stopped) => {
                    for stop in stopped {
                        self.term.lines.say(&stop.to_string())?;
                    }
                }
                Err(e) => self.term.lines.say(&e.to_string())?,
            },
            LoopCommand::Invalid(e) => self.term.lines.say(&e.to_string())?,
            LoopCommand::Start { interval, task } => {
                match self.loops.create(interval, &task, now()) {
                    Ok(number) => {
                        self.term.lines.say(&created_text(number, interval))?;
                        self.run_due().await?;
                    }
                    Err(e) => self.term.lines.say(&e.to_string())?,
                }
            }
        }
        Ok(())
    }

    pub(super) async fn goal_command(&mut self, command: GoalCommand) -> anyhow::Result<()> {
        let starts = !command.at_once();
        self.term
            .lines
            .say(&sanitize(&self.loops.goal_command(command, now())))?;
        if starts {
            self.run_due().await?;
        }
        Ok(())
    }

    /// The conversation of the goal is left.
    pub(super) fn stop_goal(&mut self) -> std::io::Result<()> {
        if let Some(stopped) = self.loops.stop_goal() {
            self.term.lines.say(&stopped.to_string())?;
        }
        Ok(())
    }

    /// A turn that was no run ended: one that the user stopped ends the goal too.
    pub(super) fn own_turn_ended(&mut self, event: &Event) -> std::io::Result<()> {
        if !self.loops.is_running()
            && let Some(outcome) = RunOutcome::of(event)
        {
            self.turn_ended(outcome)?;
        }
        Ok(())
    }

    /// Starts the run that is due, if any, and waits for its end. At the budget's stop threshold
    /// the loop is stopped instead, with the reset time of the limits.
    pub(super) async fn run_due(&mut self) -> anyhow::Result<()> {
        let stop_percent = self.ctx.config.settings.budget.stop_percent.get();
        let over = self
            .status
            .and_then(|(_, sliding, weekly)| over_budget(sliding, weekly, stop_percent));
        let (run, stopped) = self.loops.take_due(now(), over);
        for s in &stopped {
            self.term.lines.say(&s.to_string())?;
        }
        if stopped
            .iter()
            .any(|s| matches!(s.reason, StopReason::Budget(_)))
            && let Some(note) = budget::reset_note(&self.session.client).await
        {
            self.term.lines.notice(&note)?;
        }
        let Some(run) = run else {
            return Ok(());
        };
        self.term
            .lines
            .say(&format!("{} {}", run.mark(), sanitize(&run.task)))?;
        // The condition of a goal is always text.
        let task = match run.goal {
            Some(_) => Input::Empty,
            None => parse_input_with(&run.task, &self.session.workmate),
        };
        let outcome = match task {
            // A `.workmate` task is a message, like text (a self-paced loop wraps it too).
            Input::Command(Command::Workmate(call)) => match self.workmate_message(&call).await? {
                Some(text) => self.run_turn(run.message_with(&text)).await?,
                None => RunOutcome::Failed,
            },
            Input::Command(command) => {
                Box::pin(self.command(command)).await?;
                RunOutcome::Completed
            }
            Input::Text(_) | Input::Empty => self.run_turn(run.message()).await?,
        };
        self.turn_ended(outcome)?;
        Ok(())
    }

    fn turn_ended(&mut self, outcome: RunOutcome) -> std::io::Result<()> {
        for stopped in self.loops.run_finished(outcome, now()) {
            self.term.lines.say(&stopped.to_string())?;
        }
        Ok(())
    }

    /// Sends the message of a run and waits for the end of its turn.
    async fn run_turn(&mut self, text: String) -> anyhow::Result<RunOutcome> {
        self.send(Op::UserInput { text })?;
        let end = self.wait(|e| RunOutcome::of(e).is_some()).await?;
        Ok(RunOutcome::of(&end).unwrap_or(RunOutcome::Completed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    use tokio::sync::oneshot;

    /// Whether [`sleep_until`] returns while a task blocks the only worker of the runtime; the
    /// limit of the wait is no timer of that runtime either.
    fn returns_with_a_blocked_worker(due: Instant) -> bool {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (started_tx, started) = oneshot::channel();
            let (release, hold) = mpsc::channel::<()>();
            let blocker = tokio::spawn(async move {
                if started_tx.send(()).is_ok() {
                    let _ = hold.recv();
                }
            });
            started.await.unwrap();
            let (late_tx, late) = oneshot::channel();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(5));
                let _ = late_tx.send(());
            });
            let returned = tokio::select! {
                () = sleep_until(Some(due)) => true,
                _ = late => false,
            };
            drop(release);
            blocker.await.unwrap();
            returned
        })
    }

    /// The next turn of a goal is due at the moment the last one ended.
    #[test]
    fn a_run_due_now_starts_while_a_task_blocks_the_runtime_worker() {
        assert!(returns_with_a_blocked_worker(now()));
    }

    #[test]
    fn a_later_run_starts_in_time_while_a_task_blocks_the_runtime_worker() {
        let due = now() + Duration::from_millis(50);
        assert!(returns_with_a_blocked_worker(due));
        assert!(now() >= due);
    }
}
