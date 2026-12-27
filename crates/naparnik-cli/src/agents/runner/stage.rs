//! The end of an agent, also an early one: asked to finish, it gets one more turn without tools
//! ([`Op::Conclude`]) and answers with what it has.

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
                self.complete = tool_calls.is_empty() && !*perhaps_cut && !text.trim().is_empty();
                self.streamed.clear();
                if *perhaps_cut {
                    self.streamed.push_str(text);
                }
            }
            _ => {}
        }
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
    /// Stops the child's turn; the last answer follows in [`Self::interrupted`]. The end at once
    /// while the model has not said a word.
    pub(super) fn finish_early(&mut self) -> Option<Status> {
        if self.stage == Stage::Silent {
            return Some(Status::Early);
        }
        progress(&self.ctx, text::FINISHING);
        self.stage = Stage::Stopping;
        let _ = self.engine.ops.send(Op::Interrupt);
        None
    }

    pub(super) fn interrupted(&mut self) -> Option<Status> {
        match self.stage {
            Stage::Silent | Stage::Working if self.limit => Some(Status::Limit),
            Stage::Silent | Stage::Working => Some(Status::Stopped),
            Stage::Stopping => {
                self.stage = Stage::LastAnswer(sleep(LAST_ANSWER_TIMEOUT).deadline());
                let text = model_text::FINISH.to_owned();
                let _ = self.engine.ops.send(Op::Conclude { text });
                None
            }
            Stage::LastAnswer(_) => Some(Status::Early),
        }
    }

    pub(super) fn completed(&self, stopped_by_user: bool) -> Status {
        match self.stage {
            Stage::LastAnswer(_) => Status::Early,
            _ if self.limit || stopped_by_user => Status::Limit,
            _ => Status::Done,
        }
    }
}
