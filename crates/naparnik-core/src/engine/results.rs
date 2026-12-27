//! The result of a client call: what the model gets and what the screen shows.

use std::io;

use naparnik_api::{OutgoingContent, OutgoingMessage, ToolContent, ToolStatus};

use super::{Pending, State, TurnStats, preview};
use crate::background::is_kept_marker;
use crate::model_text::batch_cut;
use crate::protocol::{CallStatus, Event};
use crate::tool::{ToolOutcome, ToolOutput, truncate_for_both};

impl State {
    /// Ends the turn's [`State::partial`]: results of calls that are still pending (their send
    /// failed) move into [`Pending::done`], the rest are dropped.
    pub(super) fn keep_partial_results(&mut self) {
        let partial = std::mem::take(&mut self.partial);
        if let Some(pending) = &mut self.pending {
            for (call_id, content) in partial {
                if pending.calls.iter().any(|c| c.id == call_id) {
                    pending.done.insert(call_id, content);
                }
            }
        }
    }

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
// request, but no byte limit. Allow eight parallel reads of 30,000 Cyrillic
// characters at two bytes each (480,000 bytes), plus room for the JSON fields.
// The 384,000-token context is a separate limit.
const MAX_BATCH_BYTES: usize = 512 * 1024;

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
pub(super) fn limit_batch(message: &mut OutgoingMessage, pending: Option<&Pending>) -> bool {
    if !matches!(message.content, OutgoingContent::ToolResults(_)) {
        return true;
    }
    let mut size = Size(0);
    if serde_json::to_writer(&mut size, message).is_err() {
        return false;
    }
    match &mut message.content {
        OutgoingContent::ToolResults(results) if size.0 > MAX_BATCH_BYTES => {
            fit_results(results, size.0 - MAX_BATCH_BYTES, pending)
        }
        _ => true,
    }
}

/// Leave small results whole. Share the rest equally among the largest,
/// sorting references only so call order and statuses cannot change.
fn fit_results(results: &mut [ToolContent], excess: usize, pending: Option<&Pending>) -> bool {
    // Reserve enough digits for any omission count, including the note's own cost.
    let note = batch_cut(usize::MAX);
    let notice = encoded_len(&note);
    let mut texts: Vec<_> = results
        .iter_mut()
        .enumerate()
        .filter_map(|(i, result)| Output::new(result, pending, i))
        .filter(|output| output.chars >= note.len())
        .collect();
    texts.sort_unstable_by_key(|output| output.bytes);
    let total: usize = texts.iter().map(|output| output.bytes).sum();
    let Some(mut room) = total.checked_sub(excess) else {
        return false;
    };
    let count = texts.len();
    for (i, output) in texts.into_iter().enumerate() {
        let share = room / (count - i);
        if output.bytes <= share {
            room -= output.bytes;
        } else if share >= notice {
            output.shorten(share - notice, note.len());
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

/// Only the tool output can give up space. Appended instructions and pointers
/// to saved output count against the request but are never part of the cut.
struct Output<'a> {
    text: &'a mut String,
    end: usize,
    command: Option<(String, String)>,
    chars: usize,
    bytes: usize,
}

impl<'a> Output<'a> {
    fn new(result: &'a mut ToolContent, pending: Option<&Pending>, i: usize) -> Option<Self> {
        let text = result.content.as_mut()?;
        let end = pending
            .and_then(|p| p.rules_from.get(&result.tool_call_id))
            .copied()
            .unwrap_or(text.len());
        let output = text.get(..end)?;
        let call = pending.and_then(|p| p.calls.get(i));
        let command = match call.map(|call| call.name.as_str()) {
            Some("run_command" | "command_output" | "command_stop") => split_markers(output),
            _ => None,
        };
        let plain = command.as_ref().map_or(output, |(body, _)| body.as_str());
        let chars = plain.chars().count();
        let bytes = encoded_len(plain);
        Some(Self {
            text,
            end,
            command,
            chars,
            bytes,
        })
    }

    /// Keep both ends and never increase the character count, even when a
    /// few six-byte escapes would pay for the notice.
    fn shorten(self, mut bytes: usize, reserved: usize) {
        let (plain, markers) = match &self.command {
            Some((body, markers)) => (body.as_str(), markers.as_str()),
            None => (&self.text[..self.end], ""),
        };
        let pairs = (self.chars - reserved) / 2;
        let (mut head, mut tail) = (0, plain.len());
        for (first, last) in plain.chars().zip(plain.chars().rev()).take(pairs) {
            let cost = encoded_char(first) + encoded_char(last);
            if cost > bytes {
                break;
            }
            bytes -= cost;
            head += first.len_utf8();
            tail -= last.len_utf8();
        }
        let note = batch_cut(plain[head..tail].chars().count());
        let short = format!("{}{note}{markers}{}", &plain[..head], &plain[tail..]);
        self.text.replace_range(..self.end, &short);
    }
}

/// An earlier cut already put a marker near the middle. Set it aside before
/// measuring the removable text, then restore it alongside the new note.
fn split_markers(output: &str) -> Option<(String, String)> {
    output.lines().any(is_kept_marker).then(|| {
        output
            .split_inclusive('\n')
            .partition(|line| !is_kept_marker(line.trim_end_matches('\n')))
    })
}
