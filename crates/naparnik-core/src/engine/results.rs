//! The result of a client call: what the model gets and what the screen shows.

use std::io;

use naparnik_api::{OutgoingContent, OutgoingMessage, ToolContent, ToolStatus};

use super::{State, TurnStats, preview};
use crate::model_text::BATCH_CUT;
use crate::protocol::{CallStatus, Event};
use crate::tool::{ToolOutcome, ToolOutput, truncate_for_both};

impl State {
    /// The call has run. Its result also carries the news about background commands
    /// ([`crate::background`]), which the screen has got already.
    pub(super) fn finish_run(&mut self, call_id: &str, output: ToolOutput, stats: &mut TurnStats) {
        stats.executed += 1;
        self.host.call_ended(call_id);
        let status = match output.status {
            ToolOutcome::Ok => ToolStatus::Ok,
            ToolOutcome::Error => ToolStatus::Error,
            ToolOutcome::Timeout => ToolStatus::Timeout,
        };
        let limit = self.config.limits.max_output_chars;
        let (mut content, shown) = truncate_for_both(&output.text, limit);
        let shown = output.display.or(shown);
        let (with_rules, mut display) = self.add_rules((call_id, status), content, shown);
        content = with_rules;
        if let Some(note) = self.config.background.notes_for_result() {
            display = display.or_else(|| Some(content.clone()));
            content = format!("{content}\n\n{note}");
        }
        self.finish(call_id, status, Some(content), (display, output.missing));
    }

    /// Records the result of a call and emits [`Event::ToolCallFinished`].
    pub(super) fn finish(
        &mut self,
        call_id: &str,
        status: ToolStatus,
        content: Option<String>,
        (display, missing): (Option<String>, bool),
    ) {
        self.emit(Event::ToolCallFinished {
            call_id: call_id.to_owned(),
            status: call_status(status),
            output_preview: preview(&display.or_else(|| content.clone()).unwrap_or_default()),
            missing,
        });
        self.partial.insert(
            call_id.to_owned(),
            ToolContent {
                tool_call_id: call_id.to_owned(),
                status,
                content,
            },
        );
    }
}

pub(super) fn call_status(status: ToolStatus) -> CallStatus {
    match status {
        ToolStatus::Ok => CallStatus::Ok,
        ToolStatus::Error => CallStatus::Error,
        ToolStatus::Timeout => CallStatus::Timeout,
        ToolStatus::Rejected | ToolStatus::Ignored => CallStatus::Rejected,
        ToolStatus::Accepted => CallStatus::Accepted,
    }
}

// docs/NAPARNIK_API.md §§1,3 and the synthetic API fixtures show a single JSON
// request, but no byte limit. Allow eight default 30,000-character ASCII reads
// plus room for the envelope. The 384,000-token context is a separate limit.
const MAX_BATCH_BYTES: usize = 256 * 1024;

/// Count the same compact JSON as the API client without allocating another
/// copy of a potentially very large batch.
struct Size(usize);

impl io::Write for Size {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Apply to the outgoing copy after adding notes and choosing no_generate.
/// False means even the mandatory fields and truncation notices cannot fit.
pub(super) fn limit_batch(message: &mut OutgoingMessage) -> bool {
    if !matches!(message.content, OutgoingContent::ToolResults(_)) {
        return true;
    }
    let mut size = Size(0);
    if serde_json::to_writer(&mut size, message).is_err() {
        return false;
    }
    match &mut message.content {
        OutgoingContent::ToolResults(results) if size.0 > MAX_BATCH_BYTES => {
            fit_results(results, size.0 - MAX_BATCH_BYTES)
        }
        _ => true,
    }
}

/// Leave small results whole. Share the rest equally among the largest,
/// sorting references only so call order and statuses cannot change.
fn fit_results(results: &mut [ToolContent], excess: usize) -> bool {
    let mut texts: Vec<_> = results
        .iter_mut()
        .filter_map(|result| result.content.as_mut())
        .filter(|text| text.chars().count() >= BATCH_CUT.len())
        .map(|text| (encoded_len(text), text))
        .collect();
    texts.sort_unstable_by_key(|(len, _)| *len);
    let total: usize = texts.iter().map(|(len, _)| len).sum();
    let Some(mut room) = total.checked_sub(excess) else {
        return false;
    };
    let notice = encoded_len(BATCH_CUT);
    let count = texts.len();
    for (i, (len, text)) in texts.into_iter().enumerate() {
        let share = room / (count - i);
        if len <= share {
            room -= len;
        } else if share >= notice {
            shorten(text, share - notice);
            room -= share;
        } else {
            return false;
        }
    }
    true
}

/// Bytes between the quotes of a JSON string, including escape sequences.
fn encoded_len(text: &str) -> usize {
    text.chars().map(encoded_char).sum()
}

fn encoded_char(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        c if c < ' ' => 6,
        _ => c.len_utf8(),
    }
}

/// Preserve both ends (including continuation hints) and never increase the
/// character count, even when a few six-byte escapes would pay for the notice.
fn shorten(text: &mut String, mut bytes: usize) {
    let pairs = (text.chars().count() - BATCH_CUT.len()) / 2;
    let (mut head, mut tail) = (0, text.len());
    for (first, last) in text.chars().zip(text.chars().rev()).take(pairs) {
        let cost = encoded_char(first) + encoded_char(last);
        if cost > bytes {
            break;
        }
        bytes -= cost;
        head += first.len_utf8();
        tail -= last.len_utf8();
    }
    text.replace_range(head..tail, BATCH_CUT);
}
