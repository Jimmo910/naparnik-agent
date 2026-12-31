//! An agent asked to finish can give one more answer without tools ([`Op::Conclude`])
//! if it has started work and has yet to give its final answer.

use std::time::Duration;

use naparnik_core::protocol::{Event, Op};
use tokio::time::{Instant, sleep, sleep_until};

use super::super::{model_text, text};
use super::{Child, Status, Timeout, progress};

/// One deadline for the entire concluding turn.
const LAST_ANSWER_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_secs(90)
};

/// How far the child is with an early end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// The model has not said a word yet: there is nothing to finish with.
    Silent,
    Working,
    /// Its turn is being stopped.
    Stopping,
    /// It answers with what it has; it has no tools any more.
    LastAnswer(Instant),
}

impl Stage {
    pub(super) fn finishing(self) -> bool {
        matches!(self, Self::Stopping | Self::LastAnswer(_))
    }

    pub(super) async fn last_answer_timeout(self) {
        match self {
            Self::LastAnswer(deadline) => sleep_until(deadline).await,
            _ => std::future::pending().await,
        }
    }
}

/// The concluding turn can span several messages if the model keeps calling tools.
#[derive(Default)]
pub(super) struct Conclusion {
    pub(super) expired: bool,
    complete: bool,
    streamed: String,
}

impl Conclusion {
    pub(super) fn track(&mut self, event: &Event) {
        match event {
            Event::TextDelta { text } => {
                self.complete = false;
                self.streamed.push_str(text);
            }
            Event::AssistantMessage {
                text,
                tool_calls,
                perhaps_cut,
                ..
            } => {
                self.complete = tool_calls.is_empty() && !*perhaps_cut;
                self.streamed.clear();
                if *perhaps_cut {
                    self.streamed.push_str(text);
                }
            }
            _ => {}
        }
    }

    pub(super) fn ended_blank(&self, answered: bool) -> bool {
        self.expired && self.complete && !answered
    }

    /// Called after shutdown so a final message already in the queue takes precedence.
    pub(super) fn outcome(self, last: &mut String) -> Option<Timeout> {
        if !self.expired || self.complete {
            return None;
        }
        if !self.streamed.trim().is_empty() {
            *last = self.streamed;
            Some(Timeout::Cut)
        } else if last.is_empty() {
            Some(Timeout::Empty)
        } else {
            Some(Timeout::Previous)
        }
    }
}

impl Child {
    pub(super) fn track_answer(&mut self, text: &str, final_message: bool) {
        if self.stage == Stage::Silent {
            self.stage = Stage::Working;
        }
        let has_text = !text.trim().is_empty();
        self.answered = final_message && has_text;
        if has_text {
            text.clone_into(&mut self.text);
        }
    }

    /// Stops the child's turn. [`Self::interrupted`] asks for a last answer if needed.
    pub(super) fn finish_early(&mut self) -> Option<Status> {
        if self.stage == Stage::Silent {
            // The finish request can win the select with the first answer already queued.
            self.track_queued();
            // The user can decline the key budget before the first message.
            return Some(if self.limit {
                Status::Limit
            } else if self.answered {
                Status::Done
            } else {
                Status::Early
            });
        }
        progress(&self.ctx, text::FINISHING);
        self.stage = Stage::Stopping;
        let _ = self.engine.ops.send(Op::Interrupt);
        None
    }

    pub(super) fn interrupted(&mut self) -> Option<Status> {
        match self.stage {
            _ if self.limit => Some(Status::Limit),
            Stage::Silent | Stage::Working => Some(Status::Stopped),
            // Only the end-of-turn hook or the budget request may have been interrupted.
            Stage::Stopping if self.answered => Some(Status::Done),
            Stage::Stopping => {
                self.stage = Stage::LastAnswer(sleep(LAST_ANSWER_TIMEOUT).deadline());
                let text = model_text::FINISH.to_owned();
                let _ = self.engine.ops.send(Op::Conclude { text });
                None
            }
            Stage::LastAnswer(_) => Some(Status::Early),
        }
    }

    pub(super) fn completed(&mut self, stopped_by_user: bool) -> Option<Status> {
        match self.stage {
            Stage::LastAnswer(_) if !self.answered => Some(Status::NoFinalAnswer { early: true }),
            Stage::LastAnswer(_) => Some(Status::Early),
            _ if self.limit || stopped_by_user => Some(Status::Limit),
            // The turn may have completed just before the interrupt reached the engine.
            Stage::Stopping => self.interrupted(),
            _ if self.answered => Some(Status::Done),
            _ => Some(Status::NoFinalAnswer { early: false }),
        }
    }
}
