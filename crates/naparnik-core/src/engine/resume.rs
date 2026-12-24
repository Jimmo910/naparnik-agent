//! Where a resumed session goes on ([`ResumeState`]) and how the engine takes it over.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use naparnik_api::{ApiError, ToolCall};

use super::diagnostics::Stopped;
use super::{Pending, State, title};
use crate::model_text;
use crate::protocol::{Event, Op};
use crate::session::{Journal, JournalRecord, PendingCall, SessionState};

/// Where a resumed session continues (from the last state line of its journal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeState {
    pub conversation_uuid: String,
    /// The parent of the next message.
    pub leaf_uuid: Option<String>,
    /// Unanswered calls of the leaf: closed with `rejected` + `no_generate` before the first
    /// new input.
    pub pending_calls: Vec<PendingCall>,
    /// As saved; a resume makes the preamble due anyway (the files must be read again).
    pub preamble_due: bool,
    /// `(context_tokens, max_context)` of the conversation's last [`Event::Usage`] (none after
    /// a later compaction): the between-turns compaction check works for the first input.
    pub last_usage: Option<(u64, u64)>,
    /// The session title from `RenameChat` or `/rename`, kept in the state lines written after
    /// the resume.
    pub title: Option<String>,
    /// Directories that were added to the project: the first message asks about them.
    pub extra_dirs: Vec<PathBuf>,
    /// The user gave the title (`/rename`): `RenameChat` must not change it.
    pub title_by_user: bool,
    /// The last answer was stopped by the user and nothing was sent after it.
    pub answer_stopped: bool,
}

impl ResumeState {
    /// From a journal state line; `None` if the session had no conversation yet. The mode of
    /// the state is applied by the front end (it builds the policy).
    pub fn from_state(state: &SessionState) -> Option<Self> {
        Some(Self {
            conversation_uuid: state.conversation_uuid.clone()?,
            leaf_uuid: state.leaf_uuid.clone(),
            pending_calls: state.pending_calls.clone(),
            preamble_due: state.preamble_due,
            last_usage: None,
            title: state.title.clone(),
            extra_dirs: state.extra_dirs.clone(),
            title_by_user: false,
            answer_stopped: false,
        })
    }

    /// From a journal: its last state line (see [`ResumeState::from_state`]) and the last
    /// [`Event::Usage`] of the conversation, unless a compaction, a new conversation or
    /// [`Op::NewConversation`] came after it.
    pub fn from_journal(journal: &Journal) -> Option<Self> {
        let mut resume = Self::from_state(journal.last_state.as_ref()?)?;
        let last = journal
            .records
            .iter()
            .rev()
            .find_map(|record| match record {
                JournalRecord::Event {
                    event:
                        Event::Usage {
                            context_tokens,
                            max_context,
                            ..
                        },
                    ..
                } => Some(Some((*context_tokens, *max_context))),
                JournalRecord::Event {
                    event: Event::Compacted { .. } | Event::ConversationStarted { .. },
                    ..
                }
                | JournalRecord::Op {
                    op: Op::NewConversation,
                    ..
                } => Some(None),
                JournalRecord::Op {
                    op: Op::Rewind(request),
                    ..
                } if request.to.is_some() => Some(None),
                _ => None,
            });
        resume.last_usage = last.flatten();
        resume.title_by_user = title::renamed_by_user(&journal.records);
        resume.answer_stopped = answer_stopped(&journal.records);
        Some(resume)
    }
}

/// No message of the user came after the last answer that was stopped.
fn answer_stopped(records: &[JournalRecord]) -> bool {
    let last = records.iter().rev().find(|record| {
        matches!(
            record,
            JournalRecord::CutAnswer { .. }
                | JournalRecord::Event {
                    event: Event::UserMessage { .. },
                    ..
                }
        )
    });
    matches!(last, Some(JournalRecord::CutAnswer { .. }))
}

impl State {
    /// Asks the server whether the conversation of a resume still exists. An interrupt or a
    /// shutdown gives the check up (`Ok`: the conversation is kept; the next send will tell).
    pub(super) async fn check_resume(&mut self, conversation: &str) -> Result<(), ApiError> {
        let backend = Arc::clone(&self.backend);
        let conversation = conversation.to_owned();
        self.race(async move { backend.get_conversation(&conversation).await.map(drop) })
            .await
            .unwrap_or(Ok(()))
    }

    pub(super) fn apply_resume(&mut self, resume: ResumeState) {
        self.pending = match &resume.leaf_uuid {
            Some(leaf) if !resume.pending_calls.is_empty() => Some(Pending {
                parent: leaf.clone(),
                calls: resume
                    .pending_calls
                    .into_iter()
                    .map(|c| ToolCall {
                        id: c.id,
                        name: c.name,
                        arguments: String::new(),
                    })
                    .collect(),
                done: HashMap::new(),
                restored: true,
            }),
            _ => None,
        };
        self.conversation = Some(resume.conversation_uuid);
        self.leaf = resume.leaf_uuid;
        self.reported.stopped = resume.answer_stopped.then(|| Stopped {
            leaf: self.leaf.clone(),
        });
        self.last_usage = resume.last_usage;
        self.title = resume.title;
        self.dirs.restore = resume.extra_dirs;
        self.title_by_user = resume.title_by_user;
        self.preamble_due = true;
        self.refresh_note = Some(model_text::RESUMED_NOTE);
        self.rules_resumed();
        self.config.read_tracker.clear();
    }
}
