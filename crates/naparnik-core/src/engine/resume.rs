//! Where a resumed session goes on ([`ResumeState`]) and how the engine takes it over.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use naparnik_api::{ApiError, ErrorKind, ToolCall, ToolContent, ToolStatus};

use super::{CompactHold, EngineConfig, Pending, State, attachments::FileHistory, title};
use crate::protocol::{CallStatus, Event, Op, PlanItem};
use crate::session::{
    Journal, JournalRecord, PendingCall, SessionState, StoppedAt, UnconfirmedCall,
};
use crate::{model_text, text};

/// Where a resumed session continues (from the last state line of its journal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeState {
    pub conversation_uuid: String,
    /// The parent of the next message.
    pub leaf_uuid: Option<String>,
    /// Unanswered calls of the leaf, closed with `no_generate` before the first new input.
    pub pending_calls: Vec<PendingCall>,
    /// Information recovered from events, absent when only a state line is available.
    pub context: ResumeContext,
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumeContext {
    files: FileHistory,
    done: HashMap<String, ToolContent>,
    uncertain: HashSet<String>,
    arguments: HashMap<String, String>,
    refused: Vec<UnconfirmedCall>,
    last_plan: Option<(Option<String>, Vec<PlanItem>)>,
    /// Context size before the last compaction and the measurements to replay after it.
    compact_from: Option<u64>,
    after_compact: Vec<(u64, u64)>,
}

impl From<&ToolCall> for PendingCall {
    fn from(call: &ToolCall) -> Self {
        Self {
            id: call.id.clone(),
            name: call.name.clone(),
        }
    }
}

impl EngineConfig {
    /// Restore the journal's numbering and attachment grants even after /new.
    pub fn resume_journal(&mut self, journal: &Journal) {
        self.resume = ResumeState::from_journal(journal);
        if self.resume.is_none() {
            self.file_history = FileHistory::restore(journal);
        }
    }

    // Do this before checking whether the last conversation is still accessible.
    pub(super) fn take_file_history(&mut self) -> FileHistory {
        match &mut self.resume {
            Some(resume) => std::mem::take(&mut resume.context.files),
            None => std::mem::take(&mut self.file_history),
        }
    }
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
            unconfirmed_calls: self.context.refused.clone(),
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
            context: ResumeContext {
                refused: state.unconfirmed_calls.clone(),
                ..ResumeContext::default()
            },
            preamble_due: state.preamble_due,
            last_usage: None,
            title: state.title.clone(),
            extra_dirs: state.extra_dirs.clone(),
            title_by_user: false,
            stopped: None,
        })
    }

    /// A reset starts a new plan and usage history. A rewind can be recorded before
    /// its new position is saved, so look for pending results at the last saved leaf.
    pub fn from_journal(journal: &Journal) -> Option<Self> {
        let mut resume = Self::from_state(journal.last_state.as_ref()?)?;
        let records = &journal.records;
        let start = records
            .iter()
            .rposition(resets_context)
            .map_or(0, |i| i + 1);
        let current = &records[start..];
        resume.restore_context(current);
        resume.context.files = FileHistory::restore(journal);
        if !resume.pending_calls.is_empty() {
            resume.restore_results(records);
        }
        resume.title_by_user = title::renamed_by_user(records);
        // Another leaf: the calls of the stopped turn were closed after it.
        resume.stopped = last_stop(records)
            .filter(|stopped| stopped.leaf == resume.leaf_uuid)
            .cloned();
        Some(resume)
    }

    fn restore_context(&mut self, records: &[JournalRecord]) {
        let mut plan = None;
        for record in records {
            let JournalRecord::Event { event, .. } = record else {
                continue;
            };
            match event {
                Event::PlanUpdated { explanation, items } => plan = Some((explanation, items)),
                Event::Compacted { .. } => {
                    self.context.compact_from = Some(self.last_usage.take().map_or(0, |(n, _)| n));
                    self.context.after_compact.clear();
                }
                Event::Usage {
                    context_tokens,
                    max_context,
                    ..
                } => {
                    let usage = (*context_tokens, *max_context);
                    self.last_usage = Some(usage);
                    if self.context.compact_from.is_some() {
                        self.context.after_compact.push(usage);
                    }
                }
                _ => {}
            }
        }
        self.context.last_plan = plan.map(|(why, items)| {
            let heading = model_text::resumed_plan(why.as_deref());
            (Some(heading), items.clone())
        });
    }

    /// A call id can recur in an older answer. At the leaf, remember both the last
    /// event and whether the call started before an interruption closed the batch.
    fn restore_results(&mut self, records: &[JournalRecord]) {
        let mut latest = HashMap::new();
        let mut started = HashSet::new();
        for record in records.iter().rev() {
            let JournalRecord::Event { event, .. } = record else {
                continue;
            };
            match event {
                Event::AssistantMessage {
                    uuid, tool_calls, ..
                } => {
                    if Some(uuid) != self.leaf_uuid.as_ref() {
                        return;
                    }
                    // Preserve the path or command if the closing itself is refused.
                    self.context.arguments = tool_calls
                        .iter()
                        .map(|call| (call.id.clone(), call.arguments.clone()))
                        .collect();
                    break;
                }
                Event::ToolCallStarted { call_id, .. } => {
                    started.insert(call_id);
                    latest.entry(call_id).or_insert(event);
                }
                // Older versions appended this refusal on resume even for completed calls.
                Event::ToolCallFinished {
                    status: CallStatus::Rejected,
                    output_preview,
                    ..
                } if output_preview == text::CLOSED_BEFORE_INPUT => continue,
                Event::ToolCallFinished { call_id, .. } => {
                    latest.entry(call_id).or_insert(event);
                }
                _ => {}
            }
        }
        for call in &self.pending_calls {
            let Some(event) = latest.get(&call.id) else {
                continue;
            };
            self.context
                .restore_result(&call.id, event, started.contains(&call.id));
        }
    }
}

fn resets_context(record: &JournalRecord) -> bool {
    match record {
        JournalRecord::Event {
            event: Event::ConversationStarted { .. },
            ..
        }
        | JournalRecord::Op {
            op: Op::NewConversation,
            ..
        } => true,
        JournalRecord::Op {
            op: Op::Rewind(request),
            ..
        } => request.to.is_some(),
        _ => false,
    }
}

impl ResumeContext {
    fn restore_result(&mut self, id: &str, event: &Event, started: bool) {
        let mut unknown = || {
            self.uncertain.insert(id.to_owned());
            (ToolStatus::Rejected, model_text::UNKNOWN_CALL.to_owned())
        };
        let (status, text) = match event {
            Event::ToolCallStarted { .. } => unknown(),
            Event::ToolCallFinished {
                status,
                output_preview,
                ..
            } => {
                let finished = |status| (status, model_text::finished_call(output_preview));
                match status {
                    CallStatus::Ok => finished(ToolStatus::Ok),
                    CallStatus::Error => finished(ToolStatus::Error),
                    CallStatus::Timeout => finished(ToolStatus::Timeout),
                    // The service may have acted on the approval before sending headers.
                    CallStatus::Accepted => unknown(),
                    CallStatus::Rejected if started && output_preview == text::INTERRUPTED => {
                        unknown()
                    }
                    CallStatus::Rejected => return,
                }
            }
            _ => return,
        };
        self.done.insert(
            id.to_owned(),
            ToolContent {
                tool_call_id: id.to_owned(),
                status,
                content: Some(text),
            },
        );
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
        let mut resume = self.config.resume.take()?;
        self.pending = match &resume.leaf_uuid {
            Some(leaf) if !resume.pending_calls.is_empty() => Some(Pending {
                parent: leaf.clone(),
                calls: resume
                    .pending_calls
                    .into_iter()
                    .map(|c| ToolCall {
                        arguments: resume.context.arguments.remove(&c.id).unwrap_or_default(),
                        id: c.id,
                        name: c.name,
                    })
                    .collect(),
                done: resume.context.done,
                // The journal has screen previews, without the appended rules.
                rules_from: HashMap::new(),
                uncertain: resume.context.uncertain,
                restored: true,
            }),
            _ => None,
        };
        self.conversation = Some(resume.conversation_uuid);
        self.leaf = resume.leaf_uuid;
        self.steer.refused = resume.context.refused;
        self.reported.stopped = resume.stopped;
        self.last_usage = resume.last_usage;
        self.compact_hold = resume.context.compact_from.map(|base| CompactHold {
            base,
            measured: false,
            low: None,
        });
        for (used, max) in resume.context.after_compact {
            self.update_compact_hold(used, max);
        }
        self.last_plan = resume.context.last_plan;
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
