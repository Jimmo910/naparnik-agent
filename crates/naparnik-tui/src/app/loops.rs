//! `/loop` in the TUI: the app drives the shared scheduler ([`naparnik_core::loops`]) by its own
//! clock (the time of the last key or tick). A due run starts on a tick (or right after the
//! `/loop` that created it) and only while the app is idle: no turn, no dialog, no `/resume`
//! list, no message waiting for its turn to start (a message the user sent goes first). A run is sent as an op and echoed with its mark; the input field is
//! never touched, so a draft typed meanwhile stays as it is. The host gives the session's limits
//! and pacing handle with [`App::set_loops`], again after a session switch (the old loops end).
//! The goal of `/goal` is a loop of the same scheduler: its next turn starts on the tick after the
//! last one, unless the user's messages or a dialog come first.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use naparnik_core::config::DEFAULT_BUDGET_STOP_PERCENT;
use naparnik_core::loops::{
    GoalCommand, LoopCommand, LoopLimits, LoopPace, LoopsView, Run, RunOutcome, Scheduler,
    StopReason, Stopped, created_text, over_budget,
};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::Command;

use super::{App, AppEffect};
use crate::host::HostRequest;

/// A run waits this long for the host's answer to a request: `/rewind` and the like open a dialog
/// with it, which a turn would close.
const HOST_WAIT: Duration = Duration::from_secs(5);

/// The effect sends something the engine answers with a turn.
pub(super) fn starts_turn(effect: &AppEffect) -> bool {
    matches!(
        effect,
        AppEffect::SendOp(Op::UserInput { .. } | Op::UserCommand { .. } | Op::Btw { .. })
    )
}

/// The loops of the session as the app drives them.
#[derive(Debug)]
pub(super) struct Loops {
    scheduler: Scheduler,
    stop_percent: u8,
    /// The app's latest time.
    now: Option<Instant>,
    /// A message was sent and its turn has not started yet.
    awaiting: bool,
    /// `/compact` was sent: the engine has not told how it ended.
    compacting: bool,
    /// When the host was asked for something it has not answered yet.
    asked: Option<Instant>,
    /// The run's turn ended like this; handled after the event.
    ended: Option<RunOutcome>,
    /// The input being handled may start a due run: a tick, or the `/loop` that created a
    /// loop. Not a key: a message the user sends when a run is due goes first.
    may_start: bool,
    /// Words of the original command, by loop number.
    typed: HashMap<usize, String>,
    goal_typed: Option<String>,
}

impl Default for Loops {
    fn default() -> Self {
        Self {
            scheduler: Scheduler::default(),
            stop_percent: DEFAULT_BUDGET_STOP_PERCENT,
            now: None,
            awaiting: false,
            compacting: false,
            asked: None,
            ended: None,
            may_start: false,
            typed: HashMap::new(),
            goal_typed: None,
        }
    }
}

impl Loops {
    /// The time of the input being handled, if it has one; `tick`: it is a tick.
    pub(super) fn see(&mut self, at: Option<Instant>, tick: bool) {
        if at.is_some() {
            self.now = at;
        }
        self.may_start = tick;
    }

    fn typed_for(&self, run: &Run) -> Option<String> {
        if run.goal.is_some() {
            self.goal_typed.clone()
        } else {
            self.typed.get(&run.number).cloned()
        }
    }
}

impl App {
    /// The session's `[loop]` limits, `budget.stop_percent` and the handle of its pacing tools.
    /// Ends the loops of the previous session, if any.
    pub fn set_loops(&mut self, limits: LoopLimits, stop_percent: u8, pace: LoopPace) {
        self.loops.scheduler = Scheduler::new(limits, pace);
        self.loops.stop_percent = stop_percent;
        self.loops.awaiting = false;
        self.loops.compacting = false;
        self.loops.asked = None;
        self.loops.ended = None;
        self.loops.typed.clear();
        self.loops.goal_typed = None;
    }

    /// The status line part: `цель: ход K из M · цикл: N, через M:SS`; `None` without any.
    pub fn loop_status(&self) -> Option<String> {
        self.loops.scheduler.status_text(self.loops.now?)
    }

    pub(super) fn between_turns(&self) -> bool {
        !self.is_occupied() && !self.loops.awaiting && !self.loops.compacting
    }

    pub(super) fn has_goal(&self) -> bool {
        self.loops.scheduler.has_goal()
    }

    pub(super) fn host_answered(&mut self) {
        self.loops.asked = None;
    }

    /// Before the app sees an engine event: the turn it ends. An error of `/compact` ends no turn.
    pub(super) fn loops_event(&mut self, event: &Event) {
        let compacted = matches!(
            event,
            Event::Compacted { .. } | Event::Warning { .. } | Event::Error { .. }
        );
        if compacted && std::mem::take(&mut self.loops.compacting) {
            return;
        }
        if matches!(event, Event::TurnStarted) {
            self.loops.awaiting = false;
        }
        if let Some(outcome) = RunOutcome::of(event) {
            self.loops.awaiting = false;
            self.loops.ended = Some(outcome);
        }
    }

    /// After every input: ends the finished run, then starts the due one if the app is idle.
    pub(super) fn drive_loops(&mut self, fx: &mut Vec<AppEffect>) {
        self.note_sent(fx);
        let Some(now) = self.loops.now else {
            return;
        };
        if fx.iter().any(|e| matches!(e, AppEffect::Host(_))) {
            self.loops.asked = Some(now);
        }
        self.finish_run(now, fx);
        if !self.free_for_run(now) {
            return;
        }
        let over = over_budget(
            self.status.sliding_5h_percent,
            self.status.weekly_percent,
            self.loops.stop_percent,
        );
        let (run, stopped) = self.loops.scheduler.take_due(now, over);
        self.loop_notices(&stopped, fx);
        if let Some(run) = run {
            let typed = self.loops.typed_for(&run);
            self.with_typed(typed, fx, |app, fx| app.start_run(&run, now, fx));
            self.note_sent(fx);
        }
    }

    /// What `fx` sends and the engine has not answered yet: no run starts before the answer.
    fn note_sent(&mut self, fx: &[AppEffect]) {
        self.loops.awaiting |= fx.iter().any(starts_turn);
        self.loops.compacting |= fx
            .iter()
            .any(|e| matches!(e, AppEffect::SendOp(Op::Compact { .. })));
    }

    fn finish_run(&mut self, now: Instant, fx: &mut Vec<AppEffect>) {
        if let Some(outcome) = self.loops.ended.take() {
            self.run_ended(outcome, now, fx);
        }
    }

    /// The message of the running run will not be sent.
    pub(super) fn run_without_turn(&mut self, outcome: RunOutcome, fx: &mut Vec<AppEffect>) {
        self.loops.awaiting = false;
        if let Some(now) = self.loops.now {
            self.run_ended(outcome, now, fx);
        }
    }

    fn run_ended(&mut self, outcome: RunOutcome, now: Instant, fx: &mut Vec<AppEffect>) {
        let stopped = self.loops.scheduler.run_finished(outcome, now);
        self.loop_notices(&stopped, fx);
    }

    fn free_for_run(&mut self, now: Instant) -> bool {
        let asked = self.loops.asked;
        std::mem::take(&mut self.loops.may_start)
            && self.turn.is_none()
            && !self.dialog_open()
            && !self.loops.awaiting
            && !self.loops.compacting
            // Its message is still to come, however long its tools run.
            && !self.is_workmate_pending()
            && !self.loops.scheduler.is_running()
            && asked.is_none_or(|at| now.saturating_duration_since(at) > HOST_WAIT)
    }

    fn start_run(&mut self, run: &Run, now: Instant, fx: &mut Vec<AppEffect>) {
        self.echo(&format!("{} {}", run.mark(), run.task), fx);
        // The condition of a goal is always text.
        let command = match run.goal {
            Some(_) => None,
            None => self.parse(&run.task),
        };
        match command {
            // A `.workmate` task is a message, like text (a self-paced loop wraps it too).
            Some(Command::Workmate(call)) => {
                if self.workmate_call(&call, Some(run.clone()), fx) {
                    self.loops.awaiting = true;
                } else {
                    self.run_ended(RunOutcome::Failed, now, fx);
                }
            }
            Some(command) => {
                self.command(command, fx);
                self.run_ended(RunOutcome::Completed, now, fx);
            }
            None => {
                fx.push(AppEffect::SendOp(Op::UserInput {
                    text: run.message(),
                }));
                self.loops.awaiting = true;
            }
        }
    }

    /// Notices of ended loops; a budget stop also shows the limits with their reset times.
    fn loop_notices(&mut self, stopped: &[Stopped], fx: &mut Vec<AppEffect>) {
        for s in stopped {
            if s.number == 0 {
                self.loops.goal_typed = None;
            } else {
                self.loops.typed.remove(&s.number);
            }
            let style = match s.reason {
                StopReason::Met(_) => self.theme.ok(),
                _ => self.theme.warning(),
            };
            self.note(&s.to_string(), style, fx);
        }
        if stopped
            .iter()
            .any(|s| matches!(s.reason, StopReason::Budget(_)))
        {
            fx.push(AppEffect::Host(HostRequest::Budget));
        }
    }

    /// `/loop ...`; a new loop's first run starts after this input ([`App::drive_loops`]).
    pub(super) fn loop_command(&mut self, command: LoopCommand, fx: &mut Vec<AppEffect>) {
        let Some(now) = self.loops.now else {
            return;
        };
        let scheduler = &mut self.loops.scheduler;
        let result = match command {
            LoopCommand::List => Ok(scheduler.list_text(now)),
            LoopCommand::Stop(target) => scheduler.stop(target).map(|stopped| {
                for s in &stopped {
                    self.loops.typed.remove(&s.number);
                }
                stopped
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
            }),
            LoopCommand::Start { interval, task } => {
                self.loops.may_start = true;
                scheduler.create(interval, &task, now).map(|number| {
                    if let Some(words) = self.typed.take() {
                        self.loops.typed.insert(number, words);
                    }
                    created_text(number, interval)
                })
            }
            LoopCommand::Invalid(e) => Err(e),
        };
        match result {
            Ok(text) => self.note_text(&text, fx),
            Err(e) => self.note(&e.to_string(), self.theme.warning(), fx),
        }
    }

    /// `/goal ...`; the first turn of a new goal starts after this input.
    pub(super) fn goal_command(&mut self, command: GoalCommand, fx: &mut Vec<AppEffect>) {
        let Some(now) = self.loops.now else {
            return;
        };
        // The queue comes before `drive_loops`: the goal may have been met by the turn just ended.
        self.finish_run(now, fx);
        self.loops.may_start |= !command.at_once();
        match &command {
            GoalCommand::Set(_) => self.loops.goal_typed = self.typed.take(),
            GoalCommand::Stop => self.loops.goal_typed = None,
            GoalCommand::Show => {}
        }
        let text = self.loops.scheduler.goal_command(command, now);
        self.note_text(&text, fx);
    }

    /// The conversation of the goal is left.
    pub(super) fn stop_goal(&mut self, fx: &mut Vec<AppEffect>) {
        let stopped = self.loops.scheduler.stop_goal();
        self.loop_notices(stopped.as_slice(), fx);
    }

    /// The loops for `/status`.
    pub(super) fn loops_view(&self) -> Option<LoopsView> {
        self.loops.scheduler.view(self.loops.now?)
    }
}
