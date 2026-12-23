//! `/goal`: work until a condition is met. A goal is a loop of the [`Scheduler`] whose next run is
//! due as soon as the last one ended; the limits, the interruption and the budget stop are those of
//! `/loop`. The model reports its check with the tool `goal_check` ([`PaceDecision::Goal`]); a turn
//! without a report counts as "not met", and [`IDLE_TURNS`] turns in a row that did nothing end the
//! goal. A session has at most one goal.

use std::time::Instant;

use super::{Loop, PaceDecision, RunOutcome, Scheduler, StopReason, Stopped, text};

/// A goal ends after so many turns in a row without a report and without a tool call: the model
/// refuses or asks something in plain text, and the next turn would only repeat it.
pub(super) const IDLE_TURNS: u32 = 3;

/// A parsed `/goal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalCommand {
    /// `/goal`: the state of the goal.
    Show,
    Stop,
    /// `/goal <condition>`: takes the place of the goal there was.
    Set(String),
}

impl GoalCommand {
    /// The arguments after `/goal`.
    pub fn parse(arg: &str) -> Self {
        match arg.trim() {
            "" => Self::Show,
            "stop" | text::STOP_IN_RUSSIAN_LAYOUT => Self::Stop,
            condition => Self::Set(condition.to_owned()),
        }
    }

    /// Carried out while a turn runs too; a new goal waits for the end of the turn.
    pub fn at_once(&self) -> bool {
        !matches!(self, Self::Set(_))
    }
}

/// What the last turn of a goal said about its condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastCheck {
    /// No turn has ended yet.
    None,
    /// The turn ended without a report.
    Unclear,
    /// Not met, with the model's reason.
    NotMet(String),
}

impl Loop {
    /// A turn of the goal completed: why the goal ends, if it does.
    pub(super) fn goal_turn_completed(
        &mut self,
        outcome: RunOutcome,
        decision: Option<PaceDecision>,
        now: Instant,
    ) -> Option<StopReason> {
        let idle = decision.is_none() && outcome == RunOutcome::Idle;
        self.idle = if idle { self.idle + 1 } else { 0 };
        self.next = Some(now);
        self.goal = Some(match decision {
            Some(PaceDecision::Goal { met: true, reason }) => {
                return Some(StopReason::Met(reason));
            }
            Some(PaceDecision::Goal { met: false, reason }) => LastCheck::NotMet(reason),
            _ => LastCheck::Unclear,
        });
        (self.idle >= IDLE_TURNS).then_some(StopReason::Idle(self.idle))
    }
}

impl Scheduler {
    fn goal(&self) -> Option<&Loop> {
        self.loops.iter().find(|l| l.goal.is_some())
    }

    /// The session has a goal that is not met yet.
    pub fn has_goal(&self) -> bool {
        self.goal().is_some()
    }

    pub(super) fn end_goal(&mut self, reason: StopReason) -> Option<Stopped> {
        let number = self.goal()?.number;
        self.remove(number, reason)
    }

    /// The conversation the goal belongs to is left (`/new`, `/rewind`).
    pub fn stop_goal(&mut self) -> Option<Stopped> {
        self.end_goal(StopReason::Command)
    }

    /// Carries out `/goal ...`; the text to print. The first run of a new goal is due at once.
    pub fn goal_command(&mut self, command: GoalCommand, now: Instant) -> String {
        match command {
            GoalCommand::Show => self.goal_text(now),
            GoalCommand::Stop => {
                let running =
                    self.running.is_some() && self.running == self.goal().map(|l| l.number);
                match self.stop_goal() {
                    Some(stopped) if running => format!("{stopped} {}", text::GOAL_TURN_GOES_ON),
                    Some(stopped) => stopped.to_string(),
                    None => text::NO_GOAL.to_owned(),
                }
            }
            GoalCommand::Set(condition) => {
                let replaced = self.stop_goal().is_some();
                let created = text::goal_created(&condition, replaced);
                self.last_number += 1;
                self.loops.push(Loop {
                    number: self.last_number,
                    task: condition,
                    interval: None,
                    runs: 0,
                    created: now,
                    next: Some(now),
                    goal: Some(LastCheck::None),
                    idle: 0,
                });
                self.sync();
                created
            }
        }
    }

    fn goal_text(&self, now: Instant) -> String {
        match self.goal() {
            Some(Loop {
                task,
                runs,
                created,
                goal: Some(check),
                ..
            }) => {
                let age = now.saturating_duration_since(*created);
                text::goal_state(task, (*runs, self.limits.max_runs), age, check)
            }
            _ => text::NO_GOAL.to_owned(),
        }
    }

    /// `ход 3 из 50`, for `/status` and the status line.
    pub(super) fn goal_brief(&self) -> Option<String> {
        let goal = self.goal()?;
        Some(text::goal_brief(goal.runs, self.limits.max_runs))
    }

    /// The row of `/status all`.
    pub(super) fn goal_row(&self) -> Option<String> {
        let goal = self.goal()?;
        let brief = text::goal_brief(goal.runs, self.limits.max_runs);
        Some(format!("{brief}  {}", text::cut(&goal.task)))
    }
}
