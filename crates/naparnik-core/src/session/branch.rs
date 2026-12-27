//! What is left of a session after the rewinds of its conversation ([`crate::rewind`]).

use super::reader::{Journal, JournalRecord};
use super::text;
use crate::prompts::shown;
use crate::protocol::{Event, Op};

/// How many user messages [`recap`] returns.
pub const RECAP_USER_MESSAGES: usize = 3;

/// The end of a session shown on resume.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recap {
    /// The last [`RECAP_USER_MESSAGES`] user messages, oldest first (uncut).
    pub user_messages: Vec<String>,
    /// The text of the last assistant message with text (uncut).
    pub assistant_text: Option<String>,
    pub answer_end: AnswerEnd,
}

/// Whether an answer of the model in a journal is whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnswerEnd {
    #[default]
    Whole,
    /// Taken from the saved conversation after a cut ([`Event::AssistantMessage`]).
    PerhapsCut,
    /// Stopped or cut: the text is what was shown of it ([`JournalRecord::CutAnswer`]).
    Cut,
}

impl AnswerEnd {
    /// What the recap says behind the text; nothing of a whole answer.
    pub fn note(self) -> &'static str {
        match self {
            Self::Whole => "",
            Self::PerhapsCut => text::RECAP_PERHAPS_CUT,
            Self::Cut => text::RECAP_CUT,
        }
    }
}

impl Journal {
    /// The records of the branch that is left after the rewinds of the conversation
    /// ([`crate::rewind`]): without the messages gone back over and what came after them.
    pub fn branch(&self) -> Vec<&JournalRecord> {
        let mut out: Vec<&JournalRecord> = Vec::new();
        // The number of each message that is left and how much came before it.
        let mut messages: Vec<(usize, usize)> = Vec::new();
        let mut sent = 0;
        for record in &self.records {
            match record {
                JournalRecord::Event {
                    event: Event::UserMessage { .. },
                    ..
                } => {
                    messages.push((sent, out.len()));
                    sent += 1;
                }
                JournalRecord::Op {
                    op: Op::Rewind(request),
                    ..
                } if request.to.is_some() => {
                    let left = messages.partition_point(|(n, _)| *n < request.message);
                    if let Some((_, before)) = messages.get(left) {
                        out.truncate(*before);
                    }
                    messages.truncate(left);
                }
                _ => {}
            }
            out.push(record);
        }
        out
    }

    /// The user's messages of the [`Journal::branch`] in order: the `UserMessage` events, or the
    /// `UserInput` ops when the journal has no turn events at all (neither `UserMessage` nor `TurnStarted`: a turn stopped
    /// by the budget gate has `TurnStarted` but no `UserMessage`, and was never sent).
    pub fn user_messages(&self) -> Vec<&str> {
        let events: Vec<&str> = self
            .branch()
            .into_iter()
            .filter_map(|r| match r {
                JournalRecord::Event {
                    event: Event::UserMessage { text, .. },
                    ..
                } => Some(shown(text)),
                _ => None,
            })
            .collect();
        let turns_recorded = self.records.iter().any(|r| {
            matches!(
                r,
                JournalRecord::Event {
                    event: Event::TurnStarted,
                    ..
                }
            )
        });
        if !events.is_empty() || turns_recorded {
            return events;
        }
        self.records
            .iter()
            .filter_map(|r| match r {
                JournalRecord::Op {
                    op: Op::UserInput { text },
                    ..
                } => Some(shown(text)),
                _ => None,
            })
            .collect()
    }
}

/// The last user messages and the last assistant text, for the recap printed on resume.
pub fn recap(journal: &Journal) -> Recap {
    let branch = journal.branch();
    let mut users: Vec<String> = branch
        .iter()
        .rev()
        .filter_map(|record| {
            let JournalRecord::Event {
                event: Event::UserMessage { text, attachments },
                ..
            } = record
            else {
                return None;
            };
            Some(with_attachments(shown(text), attachments))
        })
        .take(RECAP_USER_MESSAGES)
        .collect();
    if users.is_empty() {
        users.extend(
            journal
                .user_messages()
                .into_iter()
                .rev()
                .take(RECAP_USER_MESSAGES)
                .map(str::to_owned),
        );
    }
    users.reverse();
    let answer = branch.into_iter().rev().find_map(answer);
    Recap {
        user_messages: users,
        assistant_text: answer.map(|(text, _)| text.to_owned()),
        answer_end: answer.map(|(_, end)| end).unwrap_or_default(),
    }
}

/// Display only. Input history and rewind use the original question.
pub fn with_attachments(question: &str, files: &[crate::protocol::AttachmentMeta]) -> String {
    let mut out = String::new();
    for file in files {
        out.push_str(&text::attachment_label(&file.filename, file.size_bytes));
    }
    out.push_str(question);
    out
}

/// The text of an answer of the model, if the record has one, and how it ended.
fn answer(record: &JournalRecord) -> Option<(&str, AnswerEnd)> {
    let (text, end) = match record {
        JournalRecord::Event {
            event:
                Event::AssistantMessage {
                    text,
                    perhaps_cut: true,
                    ..
                },
            ..
        } => (text.as_str(), AnswerEnd::PerhapsCut),
        JournalRecord::Event {
            event: Event::AssistantMessage { text, .. },
            ..
        } => (text.as_str(), AnswerEnd::Whole),
        JournalRecord::CutAnswer { text, .. } => (text.as_str(), AnswerEnd::Cut),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some((text, end))
}
