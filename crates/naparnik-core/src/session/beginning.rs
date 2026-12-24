//! A long message of the user in the journal. The lists of sessions read only the beginning of a
//! journal, so the line of such a message has its first words in front of it.

use serde::Deserialize;

use super::reader::{JournalRecord, Line, parse_line};
use crate::prompts::{named_files, shown};
use crate::protocol::{Event, Op};

/// A message of more bytes than this has its beginning in front of it. A shorter one takes at most
/// 192 KiB with every character escaped, so the lists, which read
/// [`SUMMARY_HEAD_BYTES`](super::SUMMARY_HEAD_BYTES), have it whole only if it starts within about
/// the first 64 KiB of the journal. One that starts further may be cut.
const LONG_MESSAGE_BYTES: usize = 32 * 1024;
/// How many characters of a long message stand in front of it.
const BEGINS_CHARS: usize = 200;

/// The beginning of the message `op` as the lists show it; `None` if it is short or no message.
pub(super) fn beginning(op: &Op) -> Option<String> {
    let Op::UserInput { text } = op else {
        return None;
    };
    if text.len() <= LONG_MESSAGE_BYTES {
        return None;
    }
    let shown = named_files(shown(text));
    let words: Vec<&str> = shown.split_whitespace().collect();
    Some(words.join(" ").chars().take(BEGINS_CHARS).collect())
}

/// The [`beginning`] in the line of an op that is cut somewhere after it.
pub(super) fn beginning_in(cut: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Start {
        begins: String,
    }
    // Not in a string of the line: the quotes there are escaped.
    const NEXT: &[u8] = b",\"op\":";
    let end = cut.windows(NEXT.len()).position(|part| part == NEXT)?;
    let mut start = cut.get(..end)?.to_vec();
    start.push(b'}');
    let start: Start = serde_json::from_slice(&start).ok()?;
    Some(start.begins)
}

/// `true` if the line `cut` is a `user_input` op with nothing between `ts` and `op`, so without a
/// [`beginning`] in front of it.
pub(super) fn is_input_without_beginning(cut: &[u8]) -> bool {
    // The writer puts the fields, and the tag of the op, in this order.
    const OP: &[u8] = b",\"op\":{\"type\":\"user_input\",";
    let ts = cut.strip_prefix(b"{\"ts\":\"");
    let after_ts = ts.and_then(|rest| rest.splitn(2, |b| *b == b'"').nth(1));
    after_ts.is_some_and(|rest| rest.starts_with(OP))
}

/// The message whose `UserMessage` is after the part read of a journal, because the message is
/// long: its op is one of the `whole` lines, with no end of a turn after it, or the line `cut` at
/// the end of that part (only its beginning is known then). Whether the budget gate refused it is
/// not known here.
pub(super) fn long_message(whole: &[&[u8]], cut: &[u8]) -> Option<String> {
    let last = whole.iter().rev().find_map(|raw| match parse_line(raw) {
        Ok(Line::Record(JournalRecord::Op {
            op: Op::UserInput { text },
            ..
        })) => Some(Some(text)),
        Ok(Line::Record(JournalRecord::Event {
            event: Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. },
            ..
        })) => Some(None),
        _ => None,
    });
    last.flatten().or_else(|| beginning_in(cut))
}
