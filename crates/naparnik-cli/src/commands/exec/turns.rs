//! The turns of one run: the task, and with `--output-schema` the requests to repair the answer.
//! A repair is a turn without tools ([`Op::Conclude`]).

use std::io::Write as _;
use std::time::Duration;

use anyhow::bail;
use naparnik_core::display::sanitize;
use naparnik_core::protocol::{Event, Op};
use tokio::time::timeout;

use super::structured::{self, Checked, Structured};
use super::{Leave, Outcome, Output, Prompt, exit_now, text};
use crate::attachments::Progress;
use crate::commands::budget;
use crate::session::Session;
use crate::signals::{Interrupts, STOP_TIMEOUT};
use crate::text as common;

/// What the turns showed so far.
pub(super) struct Turns {
    pub(super) conversation: Option<String>,
    creation: Creation,
    /// After a 402/429 or a stop for the budget: print when the limits are reset.
    pub(super) reset_time_wanted: bool,
    interrupted: bool,
    /// Refused calls of the task's own turn, the first one to complete. A repair turn refuses
    /// every call, which says nothing about the task.
    denied: Option<u32>,
    /// The larger use of the key's two limits, as last reported.
    budget_used: f64,
    /// No repair at or above this use; `None`: `--ignore-budget`. The engine does not stop a turn
    /// without tools for the budget, so it is done here.
    budget_stop: Option<f64>,
    structured: Option<Structured>,
}

enum Creation {
    Idle,
    Pending,
    Unconfirmed,
}

enum Next {
    Repair(String),
    End(Outcome),
}

impl Turns {
    pub(super) fn new(
        conversation: Option<String>,
        structured: Option<Structured>,
        budget_stop: Option<f64>,
    ) -> Self {
        Self {
            conversation,
            creation: Creation::Idle,
            reset_time_wanted: false,
            interrupted: false,
            denied: None,
            budget_used: 0.0,
            budget_stop,
            structured,
        }
    }

    /// Sends the task and follows the run to its end.
    pub(super) async fn run(
        &mut self,
        session: &mut Session,
        out: &mut Output,
        interrupts: &mut Interrupts,
        leave: &Leave,
        prompt: Prompt,
    ) -> anyhow::Result<Outcome> {
        let format = |task: String| match &self.structured {
            Some(structured) => structured.task(&task),
            None => task,
        };
        let mut op = if let Some(mut draft) = prompt.draft {
            draft.text = format(draft.text);
            if session.handle.submit_attachments(draft).is_err() {
                bail!(common::ENGINE_GONE);
            }
            None
        } else {
            Some(Op::UserInput {
                text: format(prompt.text),
            })
        };
        loop {
            let (outcome, checked) = self.turn(session, out, interrupts, leave, op).await?;
            match self.after_turn(outcome, checked) {
                Next::Repair(text) => op = Some(Op::Conclude { text }),
                Next::End(outcome) => return Ok(outcome),
            }
        }
    }

    /// One turn: its end, and with a schema the check of the answer of a completed one.
    async fn turn(
        &mut self,
        session: &mut Session,
        out: &mut Output,
        interrupts: &mut Interrupts,
        leave: &Leave,
        op: Option<Op>,
    ) -> anyhow::Result<(Outcome, Option<Checked>)> {
        let mut uploading = false;
        if let Some(op) = op
            && session.handle.ops.send(op).is_err()
        {
            bail!(common::ENGINE_GONE);
        }
        let mut progress = Progress::default();
        let mut started = false;
        loop {
            tokio::select! {
                event = session.handle.events.recv() => {
                    let Some(event) = event else {
                        // Shutdown during session_start ends the engine without a turn event.
                        if self.interrupted && !started {
                            let _ = writeln!(std::io::stderr(), "{}", common::INTERRUPTED);
                            return Ok((Outcome::Interrupted, None));
                        }
                        out.error(common::ENGINE_GONE);
                        return Ok((Outcome::Failed, None));
                    };
                    started |= matches!(event, Event::TurnStarted);
                    let outcome = self.note(&event);
                    if let Some(line) = progress.update(&event) {
                        uploading = true;
                        writeln!(std::io::stderr(), "{line}")?;
                    }
                    if uploading && matches!(out, Output::Json)
                        && let Event::Notice { message } = &event
                    {
                        writeln!(std::io::stderr(), "{}", sanitize(message))?;
                    }
                    if matches!(event, Event::UserMessage { .. }) {
                        uploading = false;
                    }
                    let checked = self.structured.as_mut().and_then(|s| s.observe(&event));
                    show(out, &event, checked.as_ref())?;
                    if let Some(outcome) = outcome {
                        // The budget gate and the message itself still use exit code 3.
                        if uploading && outcome == Outcome::Budget && incomplete_upload(session) {
                            return Ok((Outcome::Failed, None));
                        }
                        return Ok((outcome, checked));
                    }
                }
                () = interrupts.next() => {
                    if self.interrupted {
                        exit_now(leave, interrupts).await;
                    }
                    // An interrupt can end just the session_start hook. Shutdown also
                    // prevents the engine taking the queued task. Keep draining events
                    // in case the turn has already started and created a conversation.
                    let op = if started { Op::Interrupt } else { Op::Shutdown };
                    self.interrupted = session.handle.ops.send(op).is_ok();
                }
            }
        }
    }

    /// Stop writing, but keep listening for the id needed by --no-session and --ephemeral.
    pub(super) async fn close_after_error(&mut self, session: &mut Session) {
        let engine = &mut session.handle;
        let _ = timeout(Duration::from_secs(2), async {
            // A failed turn_started line can leave both user_message and the id queued.
            for _ in 0..engine.events.len() {
                let Ok(event) = engine.events.try_recv() else {
                    break;
                };
                self.note(&event);
            }
            while matches!(self.creation, Creation::Pending)
                && let Some(event) = engine.events.recv().await
            {
                self.note(&event);
            }
        })
        .await;
        let _ = engine.ops.send(Op::Shutdown);
        let drain = async {
            while let Some(event) = engine.events.recv().await {
                self.note(&event);
            }
        };
        if timeout(STOP_TIMEOUT, drain).await.is_err() {
            engine.task.abort();
            // Do not race a final POST with DELETE.
            self.conversation = None;
            let _ = writeln!(std::io::stderr(), "{}", text::EXEC_DELETE_SKIPPED);
        } else if !matches!(self.creation, Creation::Idle) {
            let _ = writeln!(std::io::stderr(), "{}", text::EXEC_NO_CONVERSATION_ID);
        }
    }

    /// What `event` says about the run; `Some`: the turn ended this way.
    fn note(&mut self, event: &Event) -> Option<Outcome> {
        if matches!(self.creation, Creation::Pending)
            && matches!(event, Event::Error { .. } | Event::TurnInterrupted)
        {
            self.creation = Creation::Unconfirmed;
        }
        match event {
            Event::UserMessage { .. } if self.conversation.is_none() => {
                self.creation = Creation::Pending;
            }
            Event::ConversationStarted { conversation_uuid } => {
                self.creation = Creation::Idle;
                self.conversation = Some(conversation_uuid.clone());
            }
            Event::Budget {
                sliding_5h_percent,
                weekly_percent,
                ..
            } => self.budget_used = sliding_5h_percent.max(*weekly_percent),
            Event::TurnCompleted { denied_calls, .. } => {
                return Some(Outcome::Completed {
                    denied: *self.denied.get_or_insert(*denied_calls),
                });
            }
            Event::TurnInterrupted => return Some(Outcome::Interrupted),
            Event::Error { kind, message, .. } => {
                self.reset_time_wanted = budget::wants_reset_time(*kind, message);
                return Some(if *kind == naparnik_api::ErrorKind::BudgetExceeded {
                    Outcome::Budget
                } else {
                    Outcome::Failed
                });
            }
            _ => {}
        }
        None
    }

    /// After a turn: the end of the run, or a repair of its answer.
    fn after_turn(&mut self, outcome: Outcome, checked: Option<Checked>) -> Next {
        match (outcome, checked) {
            (Outcome::Completed { .. }, Some(Checked::Repair { message, note })) => {
                report(&note);
                self.repair(message)
            }
            (Outcome::Completed { .. }, Some(Checked::Failed(note))) => {
                report(&note);
                Next::End(Outcome::Mismatch)
            }
            (outcome, _) => Next::End(outcome),
        }
    }

    /// The repair `message` unless Ctrl+C or the budget stops the run.
    fn repair(&mut self, message: String) -> Next {
        if self.interrupted {
            return Next::End(Outcome::Interrupted);
        }
        if let Some(stop) = self.budget_stop.filter(|stop| *stop <= self.budget_used) {
            report(&structured::budget_stop(stop));
            self.reset_time_wanted = true;
            return Next::End(Outcome::Budget);
        }
        Next::Repair(message)
    }
}

fn incomplete_upload(session: &Session) -> bool {
    session.handle.take_attachment_draft().is_some_and(|draft| {
        draft.files.iter().any(|file| {
            file.uploaded()
                .is_none_or(|f| f.status != naparnik_api::AttachmentStatus::Ready)
        })
    })
}

/// An event on the screen; the last one of a turn whose answer fits carries the answer.
fn show(out: &mut Output, event: &Event, checked: Option<&Checked>) -> anyhow::Result<()> {
    match checked {
        Some(Checked::Fits(answer)) => out.answer(event, answer),
        _ => out.event(event),
    }
}

/// Lines on stderr; they may quote property names of the model's answer.
fn report(note: &str) {
    eprintln!("{}", sanitize(note));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_tasks_own_turn_counts_the_refusals() {
        let done = |denied_calls| Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls,
            executed_calls: 0,
            stopped_by_user: false,
        };
        for (task, repair) in [(0, 2), (1, 0)] {
            let mut turns = Turns::new(None, None, None);
            let end = Some(Outcome::Completed { denied: task });
            assert_eq!(turns.note(&done(task)), end);
            assert_eq!(turns.note(&done(repair)), end);
        }
    }
}
