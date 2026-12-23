//! The end of an agent, also an early one: asked to finish, it gets one more turn without tools
//! ([`Op::Conclude`]) and answers with what it has.

use naparnik_core::protocol::Op;

use super::super::{model_text, text};
use super::{Child, Status, progress};

/// How far the child is with an early end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// The model has not said a word yet: there is nothing to finish with.
    Silent,
    Working,
    /// Its turn is being stopped.
    Stopping,
    /// It answers with what it has; it has no tools any more.
    LastAnswer,
}

impl Stage {
    pub(super) fn finishing(self) -> bool {
        matches!(self, Self::Stopping | Self::LastAnswer)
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
                self.stage = Stage::LastAnswer;
                let text = model_text::FINISH.to_owned();
                let _ = self.engine.ops.send(Op::Conclude { text });
                None
            }
            Stage::LastAnswer => Some(Status::Early),
        }
    }

    pub(super) fn completed(&self) -> Status {
        match self.stage {
            Stage::LastAnswer => Status::Early,
            _ if self.limit => Status::Limit,
            _ => Status::Done,
        }
    }
}
