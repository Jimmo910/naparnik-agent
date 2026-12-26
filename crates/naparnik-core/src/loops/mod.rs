//! `/loop`: repeating a task in the current interactive session (the line dialogue and the TUI;
//! not `exec`). [`Scheduler`] is a pure state machine shared by the front ends: time comes in
//! as a value (no clock is read here), so its tests do not sleep. The front ends only drive it:
//! [`Scheduler::take_due`] when the session is idle, [`Scheduler::run_finished`] when the run's
//! turn ended, [`Scheduler::stop`] for `/loop stop`, [`Scheduler::clear`] when the session ends.
//!
//! A fixed loop is due `interval` after the START of its previous run; a run that became due
//! while a turn was running starts once the session is idle, and at most one run per loop is
//! ever pending (runs are not accumulated). A self-paced loop (no interval) sends its task with
//! an instruction block ([`Run::message`]); before ending the turn the model calls `loop_next`
//! or `loop_stop`, which reach the scheduler through [`LoopPace`]; a turn with neither stops the
//! loop. An interrupted or failed run stops its loop, and so do the limits ([`LoopLimits`]).
//! Loops live only as long as the session: they are not saved in the journal. `/goal` is a loop of
//! the same scheduler (`goal.rs`).

mod goal;
mod model_text;
mod pace;
mod parse;
pub(crate) mod text;

use std::fmt;
use std::time::{Duration, Instant};

pub use goal::{GoalCommand, LastCheck};
pub use pace::{LoopPace, PACE_MAX, PACE_MIN, PaceDecision, clamp_delay};
pub use parse::{
    LoopCommand, LoopError, LoopTarget, MAX_INTERVAL, MIN_INTERVAL, parse_command,
    parse_command_with, parse_interval,
};
pub(crate) use text::interval as duration;

use pace::RunKind;

use crate::config::LoopSettings;
use crate::protocol::Event;

/// The limits of the loops of a session (`[loop]` settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopLimits {
    /// Loops at once.
    pub max_loops: usize,
    /// Runs of one loop.
    pub max_runs: u32,
    /// Age of a loop since it was created.
    pub max_age: Duration,
}

impl Default for LoopLimits {
    fn default() -> Self {
        Self::from(&LoopSettings::default())
    }
}

impl From<&LoopSettings> for LoopLimits {
    fn from(settings: &LoopSettings) -> Self {
        Self {
            max_loops: settings.max_loops,
            max_runs: settings.max_runs,
            max_age: Duration::from_secs(settings.max_age_hours.saturating_mul(3600)),
        }
    }
}

/// The loops as `/status` shows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopsView {
    /// How many, and when the next run starts: `2, через 4:12`; `None` without loops.
    pub brief: Option<String>,
    /// A line per loop.
    pub rows: Vec<String>,
    /// The goal of `/goal`: its turn, and the same with its condition.
    pub goal: Option<(String, String)>,
}

/// A loop of the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loop {
    /// Its number in this session (1, 2, ...; not reused).
    pub number: usize,
    pub task: String,
    /// `None`: self-paced.
    pub interval: Option<Duration>,
    /// Runs started so far.
    pub runs: u32,
    created: Instant,
    /// When the next run is due; `None` while its run is in progress (self-paced).
    next: Option<Instant>,
    /// It is a goal (`/goal`), with its last check.
    goal: Option<LastCheck>,
    /// Turns of the goal in a row that did nothing ([`goal::IDLE_TURNS`]).
    idle: u32,
}

impl Loop {
    /// A run ended normally, the model decided `decision`: when the next one is due, or why there
    /// is none.
    fn completed(
        &mut self,
        outcome: RunOutcome,
        decision: Option<PaceDecision>,
        now: Instant,
    ) -> Option<StopReason> {
        if self.goal.is_some() {
            return self.goal_turn_completed(outcome, decision, now);
        }
        if self.interval.is_some() {
            return None;
        }
        match decision {
            Some(PaceDecision::Next(delay)) => {
                self.next = Some(now + delay);
                None
            }
            Some(PaceDecision::Stop(why)) => Some(StopReason::Model(why)),
            Some(PaceDecision::Goal { .. }) | None => Some(StopReason::NoDecision),
        }
    }
}

/// A run to start now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub number: usize,
    /// 1 for the run at creation.
    pub run: u32,
    pub task: String,
    pub self_paced: bool,
    /// A turn of the goal, with the check before it. Its task is a condition, never a command.
    pub goal: Option<LastCheck>,
}

impl Run {
    /// The user message of the turn: the task, and for a self-paced loop or a goal the
    /// instruction block.
    pub fn message(&self) -> String {
        self.message_with(&self.task)
    }

    /// The user message of the turn for `text` in place of the task (the expansion of a
    /// `.workmate` command or skill). With an instruction block it starts with the typed line,
    /// which names the session ([`crate::prompts`]).
    pub fn message_with(&self, text: &str) -> String {
        let (command, instruction) = if let Some(check) = &self.goal {
            ("goal", model_text::goal_message(self.run, check))
        } else if self.self_paced {
            ("loop", model_text::self_paced_message(self.run))
        } else {
            return text.to_owned();
        };
        let sent = if text == self.task {
            instruction
        } else {
            format!("{text}\n\n{instruction}")
        };
        crate::prompts::request(&format!("/{command} {}", self.task), &sent)
    }

    /// `[цикл N, повтор K]` or `[цель, ход K]`, shown before the task in the transcript.
    pub fn mark(&self) -> String {
        if self.goal.is_some() {
            text::goal_mark(self.run)
        } else {
            text::run_mark(self.number, self.run)
        }
    }
}

/// How the turn of a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Completed,
    /// Completed, and no tool call was carried out or refused.
    Idle,
    /// Completed because the user did not let it go on at a limit.
    Refused,
    /// Esc / Ctrl+C, or a refused question (the budget one too).
    Interrupted,
    /// An error (network, API, the budget refusal).
    Failed,
}

impl RunOutcome {
    /// The outcome of a turn by the event that ends it; `None` for any other event.
    pub fn of(event: &Event) -> Option<Self> {
        match event {
            Event::TurnCompleted {
                stopped_by_user: true,
                ..
            } => Some(Self::Refused),
            Event::TurnCompleted {
                denied_calls: 0,
                executed_calls: 0,
                ..
            } => Some(Self::Idle),
            Event::TurnCompleted { .. } => Some(Self::Completed),
            Event::TurnInterrupted => Some(Self::Interrupted),
            Event::Error { .. } => Some(Self::Failed),
            _ => None,
        }
    }

    /// The user stopped the turn, whatever turn it was: the goal ends too, as its next turn would
    /// start at once.
    fn ends_goal(self) -> Option<StopReason> {
        match self {
            Self::Interrupted => Some(StopReason::Interrupted),
            Self::Refused => Some(StopReason::Refused),
            Self::Completed | Self::Idle | Self::Failed => None,
        }
    }
}

/// Why a loop ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// `/loop stop`.
    Command,
    Interrupted,
    /// The user did not let the turn go on at a limit.
    Refused,
    Failed,
    /// So many turns of the goal in a row did nothing.
    Idle(u32),
    MaxRuns(u32),
    /// Hours.
    MaxAge(u64),
    /// A self-paced turn ended without `loop_next` or `loop_stop`.
    NoDecision,
    /// `loop_stop` with the model's reason.
    Model(String),
    /// The condition of the goal is met, with the model's reason.
    Met(String),
    /// The key's limit is at `budget.stop_percent` (this percent).
    Budget(u8),
}

/// A loop that ended, for the notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    /// 0: the goal.
    pub number: usize,
    pub reason: StopReason,
}

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&text::stopped(self.number, &self.reason))
    }
}

/// The notice for a new loop: `Цикл 1: каждые 5 мин.`
pub fn created_text(number: usize, interval: Option<Duration>) -> String {
    text::created(number, interval)
}

/// `Some(stop_percent)` when a limit's known use is at or above `stop_percent`: the next run
/// must not start ([`Scheduler::take_due`]).
pub fn over_budget(sliding_5h: Option<f64>, weekly: Option<f64>, stop_percent: u8) -> Option<u8> {
    let stop = f64::from(stop_percent);
    [sliding_5h, weekly]
        .into_iter()
        .flatten()
        .any(|used| used >= stop)
        .then_some(stop_percent)
}

/// The loops of one session.
#[derive(Debug, Clone, Default)]
pub struct Scheduler {
    limits: LoopLimits,
    pace: LoopPace,
    loops: Vec<Loop>,
    last_number: usize,
    /// The loop whose run is in progress.
    running: Option<usize>,
}

impl Scheduler {
    /// `pace` is the handle the session's `loop_next` / `loop_stop` tools were given.
    pub fn new(limits: LoopLimits, pace: LoopPace) -> Self {
        Self {
            limits,
            pace,
            ..Self::default()
        }
    }

    pub fn loops(&self) -> &[Loop] {
        &self.loops
    }

    pub fn is_empty(&self) -> bool {
        self.loops.is_empty()
    }

    /// The loops of `/loop`: all but the goal.
    fn plain(&self) -> impl Iterator<Item = &Loop> {
        self.loops.iter().filter(|l| l.goal.is_none())
    }

    /// A run's turn is in progress.
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// A new loop; its first run is due at once. Returns its number.
    pub fn create(
        &mut self,
        interval: Option<Duration>,
        task: &str,
        now: Instant,
    ) -> Result<usize, LoopError> {
        if self.plain().count() >= self.limits.max_loops {
            return Err(LoopError::TooMany(self.limits.max_loops));
        }
        self.last_number += 1;
        self.loops.push(Loop {
            number: self.last_number,
            task: task.to_owned(),
            interval,
            runs: 0,
            created: now,
            next: Some(now),
            goal: None,
            idle: 0,
        });
        self.sync();
        Ok(self.last_number)
    }

    /// When the next run is due (to wait for it); `None` while a run is in progress or when
    /// nothing is scheduled.
    pub fn next_due(&self) -> Option<Instant> {
        if self.running.is_some() {
            return None;
        }
        self.loops.iter().filter_map(|l| l.next).min()
    }

    /// Call when the session is idle. Ends the loops past `max_age`, then starts the run that is
    /// due (the earliest; one at a time). With `over_budget` (see [`over_budget`]) the due loop
    /// is stopped instead of run.
    pub fn take_due(
        &mut self,
        now: Instant,
        over_budget: Option<u8>,
    ) -> (Option<Run>, Vec<Stopped>) {
        if self.running.is_some() {
            return (None, Vec::new());
        }
        let mut stopped = self.expire(now);
        let due = self
            .loops
            .iter()
            .filter(|l| l.next.is_some_and(|next| next <= now))
            .min_by_key(|l| (l.next, l.number))
            .map(|l| l.number);
        let Some(number) = due else {
            return (None, stopped);
        };
        if let Some(percent) = over_budget {
            stopped.extend(self.remove(number, StopReason::Budget(percent)));
            return (None, stopped);
        }
        let Some(l) = self.loops.iter_mut().find(|l| l.number == number) else {
            return (None, stopped);
        };
        let max_runs = self.limits.max_runs;
        if l.runs >= max_runs {
            stopped.extend(self.remove(number, StopReason::MaxRuns(max_runs)));
            return (None, stopped);
        }
        l.runs += 1;
        // Start to start: the next run is due one interval after this one starts.
        l.next = l.interval.map(|interval| now + interval);
        let run = Run {
            number,
            run: l.runs,
            task: l.task.clone(),
            self_paced: l.interval.is_none() && l.goal.is_none(),
            goal: l.goal.clone(),
        };
        self.running = Some(number);
        if run.goal.is_some() {
            self.pace.begin(RunKind::Goal);
        } else if run.self_paced {
            self.pace.begin(RunKind::SelfPaced);
        }
        (Some(run), stopped)
    }

    fn expire(&mut self, now: Instant) -> Vec<Stopped> {
        let max_age = self.limits.max_age;
        let old: Vec<usize> = self
            .loops
            .iter()
            .filter(|l| now.saturating_duration_since(l.created) >= max_age)
            .map(|l| l.number)
            .collect();
        let hours = max_age.as_secs() / 3600;
        old.into_iter()
            .filter_map(|n| self.remove(n, StopReason::MaxAge(hours)))
            .collect()
    }

    /// A turn ended (`now`: when), a run's or the user's own. Returns the notices of what it ended:
    /// the loop of the run, and the goal if the user stopped the turn.
    pub fn run_finished(&mut self, outcome: RunOutcome, now: Instant) -> Vec<Stopped> {
        let run = self.running.take();
        let own = run.and_then(|number| self.end_run(number, outcome, now));
        let goal = outcome.ends_goal().and_then(|reason| self.end_goal(reason));
        own.into_iter().chain(goal).collect()
    }

    fn end_run(&mut self, number: usize, outcome: RunOutcome, now: Instant) -> Option<Stopped> {
        let decision = self.pace.end();
        let max_runs = self.limits.max_runs;
        let l = self.loops.iter_mut().find(|l| l.number == number)?;
        let reason = match outcome {
            RunOutcome::Interrupted => Some(StopReason::Interrupted),
            RunOutcome::Failed => Some(StopReason::Failed),
            RunOutcome::Completed | RunOutcome::Idle | RunOutcome::Refused => {
                l.completed(outcome, decision, now)
            }
        };
        let reason =
            reason.or_else(|| (l.runs >= max_runs).then_some(StopReason::MaxRuns(max_runs)));
        reason.and_then(|reason| self.remove(number, reason))
    }

    /// `/loop stop`.
    pub fn stop(&mut self, target: LoopTarget) -> Result<Vec<Stopped>, LoopError> {
        let loops: Vec<usize> = self.plain().map(|l| l.number).collect();
        let numbers = match target {
            _ if loops.is_empty() => return Err(LoopError::NoLoops),
            LoopTarget::All => loops,
            LoopTarget::Number(n) if loops.contains(&n) => vec![n],
            LoopTarget::Number(n) => return Err(LoopError::NoSuch(n)),
            LoopTarget::Only if loops.len() == 1 => loops,
            LoopTarget::Only => return Err(LoopError::Ambiguous(loops.len())),
        };
        Ok(numbers
            .into_iter()
            .filter_map(|n| self.remove(n, StopReason::Command))
            .collect())
    }

    /// The session ends: every loop goes, without notices.
    pub fn clear(&mut self) {
        self.loops.clear();
        self.running = None;
        self.pace.end();
        self.sync();
    }

    fn remove(&mut self, number: usize, reason: StopReason) -> Option<Stopped> {
        let at = self.loops.iter().position(|l| l.number == number)?;
        let goal = self.loops.remove(at).goal.is_some();
        self.sync();
        let number = if goal { 0 } else { number };
        Some(Stopped { number, reason })
    }

    /// The tools are offered while a self-paced loop or a goal exists.
    fn sync(&self) {
        let self_paced = self.plain().any(|l| l.interval.is_none());
        self.pace.set_offered(self_paced, self.has_goal());
    }

    /// Time to the nearest scheduled run of a loop.
    pub fn countdown(&self, now: Instant) -> Option<Duration> {
        self.plain()
            .filter_map(|l| l.next)
            .min()
            .map(|next| next.saturating_duration_since(now))
    }

    /// `/loop list`.
    pub fn list_text(&self, now: Instant) -> String {
        let rows = self.rows(now);
        if rows.is_empty() {
            return text::NO_LOOPS.to_owned();
        }
        format!("{}\n  {}", text::LIST_TITLE, rows.join("\n  "))
    }

    fn rows(&self, now: Instant) -> Vec<String> {
        let row = |l: &Loop| {
            let next = l.next.map(|next| next.saturating_duration_since(now));
            text::row(l.number, l.interval, l.runs, next, &l.task)
        };
        self.plain().map(row).collect()
    }

    /// The loops and the goal for `/status`; `None` without any.
    pub fn view(&self, now: Instant) -> Option<LoopsView> {
        let rows = self.rows(now);
        (!self.loops.is_empty()).then(|| LoopsView {
            brief: (!rows.is_empty()).then(|| text::brief(rows.len(), self.countdown(now))),
            rows,
            goal: self.goal_brief().zip(self.goal_row()),
        })
    }

    /// The status line part (`цель: ход 3 из 50 · цикл: 2, через 4:12`); `None` without any.
    pub fn status_text(&self, now: Instant) -> Option<String> {
        let view = self.view(now)?;
        let goal = view.goal.map(|(brief, _)| text::goal_status(&brief));
        let loops = view.brief.map(|brief| text::status(&brief));
        let parts: Vec<String> = goal.into_iter().chain(loops).collect();
        Some(parts.join(" · "))
    }
}

#[cfg(test)]
mod tests;
