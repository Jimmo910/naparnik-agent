//! The shared handle between a self-paced loop or a goal and the tools the model calls in its turn
//! (`loop_next`, `loop_stop`, `goal_check` in `naparnik-tools`): the scheduler opens a run, a tool
//! records the model's decision, the scheduler takes it when the turn ends. Nothing else crosses it.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// The shortest wait `loop_next` may ask for.
pub const PACE_MIN: Duration = Duration::from_secs(60);
/// The longest wait `loop_next` may ask for.
pub const PACE_MAX: Duration = Duration::from_secs(3600);

/// What the model decided in a self-paced run or in a turn of the goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaceDecision {
    /// Wake again after this long (already clamped, [`clamp_delay`]).
    Next(Duration),
    /// End the loop, with the model's reason.
    Stop(String),
    /// The model checked the condition of the goal.
    Goal { met: bool, reason: String },
}

/// The run in progress whose tools accept a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunKind {
    SelfPaced,
    Goal,
}

impl RunKind {
    fn takes(self, decision: &PaceDecision) -> bool {
        matches!(decision, PaceDecision::Goal { .. }) == (self == Self::Goal)
    }
}

#[derive(Debug, Default)]
struct State {
    /// A self-paced loop exists: the tools are offered to the model.
    offered: bool,
    /// The same for a goal and its tool.
    goal_offered: bool,
    in_run: Option<RunKind>,
    decision: Option<PaceDecision>,
}

/// A cheap clone of the same state (the scheduler keeps one, each tool another).
#[derive(Debug, Clone, Default)]
pub struct LoopPace(Arc<Mutex<State>>);

impl LoopPace {
    pub fn new() -> Self {
        Self::default()
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The tools are offered to the model (a self-paced loop exists in the session).
    pub fn offered(&self) -> bool {
        self.with(|s| s.offered)
    }

    /// The tool of the goal is offered to the model (the session has a goal).
    pub fn goal_offered(&self) -> bool {
        self.with(|s| s.goal_offered)
    }

    /// Records the model's decision; the last one of a run wins. `false`: no run it is for is in
    /// progress, nothing was recorded.
    pub fn decide(&self, decision: PaceDecision) -> bool {
        self.with(|s| {
            let taken = s.in_run.is_some_and(|run| run.takes(&decision));
            if taken {
                s.decision = Some(decision);
            }
            taken
        })
    }

    pub(super) fn set_offered(&self, self_paced: bool, goal: bool) {
        self.with(|s| (s.offered, s.goal_offered) = (self_paced, goal));
    }

    pub(super) fn begin(&self, run: RunKind) {
        self.with(|s| {
            s.in_run = Some(run);
            s.decision = None;
        });
    }

    pub(super) fn end(&self) -> Option<PaceDecision> {
        self.with(|s| {
            s.in_run = None;
            s.decision.take()
        })
    }
}

/// `delay_seconds` of `loop_next` within [`PACE_MIN`]..=[`PACE_MAX`].
pub fn clamp_delay(seconds: u64) -> Duration {
    Duration::from_secs(seconds).clamp(PACE_MIN, PACE_MAX)
}
