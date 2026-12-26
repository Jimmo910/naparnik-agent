//! Where a resumed session goes on ([`ResumeState`]) and how the engine takes it over.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use naparnik_api::{ApiError, ErrorKind, ToolCall};

use super::{Pending, State, title};
use crate::protocol::{Event, Op};
use crate::session::{Journal, JournalRecord, PendingCall, SessionState, StoppedAt};
use crate::{model_text, text};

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
    /// The last answer under `leaf_uuid` was stopped, by the user or by the network, and nothing was
    /// sent after it.
    pub stopped: Option<StoppedAt>,
}

impl ResumeState {
    pub(super) fn saved_state(&self, current: &State) -> SessionState {
        let mut extra_dirs = self.extra_dirs.clone();
        for dir in current.extra_dirs() {
            if !extra_dirs.contains(&dir) {
                extra_dirs.push(dir);
            }
        }
        let title = if current.title_by_user {
            &current.title
        } else {
            &self.title
        };
        SessionState {
            conversation_uuid: Some(self.conversation_uuid.clone()),
            leaf_uuid: self.leaf_uuid.clone(),
            pending_calls: self.pending_calls.clone(),
            preamble_due: self.preamble_due,
            mode: current.policy.mode(),
            title: title.clone(),
            extra_dirs,
        }
    }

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
            stopped: None,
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
        // Another leaf: the calls of the stopped turn were closed after it.
        resume.stopped = last_stop(&journal.records)
            .filter(|stopped| stopped.leaf == resume.leaf_uuid)
            .cloned();
        Some(resume)
    }
}

/// Where the last answer was stopped, unless the user sent a message, went back or began a new
/// conversation after it. All records, not [`Journal::branch`]: a rewind of a later message would
/// bring the stop back, although the service has that message in the same place.
fn last_stop(records: &[JournalRecord]) -> Option<&StoppedAt> {
    let last = records.iter().rev().find_map(|record| match record {
        JournalRecord::CutAnswer { place, .. } => Some(Some(place)),
        JournalRecord::Event {
            event: Event::UserMessage { .. },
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
    last.flatten()
}

pub(super) fn failure(conversation_uuid: String, error: &ApiError) -> Event {
    let kind = error.kind();
    let message = if kind == ErrorKind::NotFound {
        text::CONVERSATION_DELETED.to_owned()
    } else {
        text::conversation_unavailable(&error.to_string())
    };
    Event::ResumeFailed {
        conversation_uuid,
        kind,
        message,
    }
}

impl State {
    /// Asks the server whether the conversation of a resume still exists. An interrupt or a
    /// shutdown gives the check up (`Ok`: the conversation is kept; the next send will tell).
    pub(super) async fn check_resume(&mut self, conversation: &str) -> Result<(), ApiError> {
        let backend = Arc::clone(&self.backend);
        self.race(async move { backend.get_conversation(conversation).await.map(drop) })
            .await
            .unwrap_or(Ok(()))
    }

    pub(super) fn apply_resume(&mut self, warning: Option<ApiError>) -> Option<Event> {
        let resume = self.config.resume.take()?;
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
        self.reported.stopped = resume.stopped;
        self.last_usage = resume.last_usage;
        self.title = resume.title;
        self.dirs.restore = resume.extra_dirs;
        self.title_by_user = resume.title_by_user;
        self.preamble_due = true;
        self.refresh_note = Some(model_text::RESUMED_NOTE);
        self.rules_resumed();
        self.config.read_tracker.clear();
        warning.map(|error| Event::Warning {
            message: text::resume_unchecked(&error.to_string()),
        })
    }
}
