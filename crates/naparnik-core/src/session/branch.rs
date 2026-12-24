//! What is left of a session after the rewinds of its conversation ([`crate::rewind`]).

use super::reader::{Journal, JournalRecord, RECAP_USER_MESSAGES, Recap};
use crate::prompts::shown;
use crate::protocol::{Event, Op};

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
                    event: Event::UserMessage { text },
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
    let users = journal.user_messages();
    let skip = users.len().saturating_sub(RECAP_USER_MESSAGES);
    let answer = journal.branch().into_iter().rev().find_map(answer);
    Recap {
        user_messages: users[skip..].iter().map(|s| (*s).to_owned()).collect(),
        assistant_text: answer.map(|(text, _)| text.to_owned()),
        answer_cut: answer.is_some_and(|(_, cut)| cut),
    }
}

/// The text of an answer of the model, if the record has one, and whether it was stopped or cut.
fn answer(record: &JournalRecord) -> Option<(&str, bool)> {
    let (text, cut) = match record {
        JournalRecord::Event {
            event: Event::AssistantMessage { text, .. },
            ..
        } => (text.as_str(), false),
        JournalRecord::CutAnswer { text, .. } => (text.as_str(), true),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some((text, cut))
}
