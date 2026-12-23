//! What is left of a session after the rewinds of its conversation ([`crate::rewind`]).

use super::reader::{Journal, JournalRecord, RECAP_USER_MESSAGES, Recap};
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
}

/// The last user messages and the last assistant text, for the recap printed on resume.
pub fn recap(journal: &Journal) -> Recap {
    let users = journal.user_messages();
    let skip = users.len().saturating_sub(RECAP_USER_MESSAGES);
    let assistant_text = journal.branch().into_iter().rev().find_map(|r| match r {
        JournalRecord::Event {
            event: Event::AssistantMessage { text, .. },
            ..
        } if !text.trim().is_empty() => Some(text.clone()),
        _ => None,
    });
    Recap {
        user_messages: users[skip..].iter().map(|s| (*s).to_owned()).collect(),
        assistant_text,
    }
}
