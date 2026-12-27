//! Saved sessions for the client: `session/list`, and for `session/load` the session with its
//! history from the journal.

use std::collections::HashMap;
use std::path::Path;

use naparnik_core::display::sanitize;
use naparnik_core::named_files;
use naparnik_core::protocol::{CallStatus, Event, Op, ToolCallInfo};
use naparnik_core::session::{
    Journal, JournalRecord, JournalSummary, find_session, format_rfc3339, list_sessions, shown,
};
use serde_json::{Value, json};

use super::live::not_started;
use super::rpc::{Failure, NOT_FOUND};
use super::text;
use super::view::View;
use crate::context::Context;
use crate::history::{self, Locked};

/// Most bytes of history sent to the client; of a longer one its end is sent.
pub(super) const MAX_HISTORY: usize = 2 * 1024 * 1024;

const USER: &str = "user_message_chunk";
const AGENT: &str = "agent_message_chunk";

/// The answer to `session/list`: the sessions with a message in them, the last active first; with
/// `cwd` only those of that directory.
pub(super) fn list(data_dir: &Path, cwd: Option<&Path>) -> Value {
    let mut sessions = list_sessions(data_dir);
    let here = |s: &JournalSummary| cwd.is_none_or(|cwd| same_dir(&s.cwd, cwd));
    sessions.retain(|s| (s.first_user_message.is_some() || s.message_unread) && here(s));
    let info = |s: &JournalSummary| {
        json!({
            "sessionId": s.session_id, "cwd": s.cwd.to_string_lossy(),
            "title": history::heading(s), "updatedAt": format_rfc3339(s.modified),
        })
    };
    let sessions: Vec<Value> = sessions.iter().map(info).collect();
    json!({"sessions": sessions})
}

/// The session `id` of the directory of `ctx`, locked, with the checks of `naparnik resume`.
pub(super) fn find(ctx: &Context, id: &str) -> Result<Locked, Failure> {
    let found = find_session(&ctx.dirs.data, id).map_err(|e| not_started(&e.into()))?;
    let found = found.filter(|found| same_dir(&found.cwd, &ctx.cwd));
    let found = found.ok_or_else(|| {
        let data = json!({"sessionId": id});
        Failure::new(NOT_FOUND, text::NO_PAST_SESSION).with_data(data)
    })?;
    let locked = history::open(&found.path).map_err(|e| not_started(&e))?;
    history::check_server(&locked.journal, &ctx.config.settings.base_url)
        .map_err(|e| not_started(&e))?;
    Ok(locked)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().ok();
    a == b || real(a).is_some_and(|a| real(b) == Some(a))
}

/// What the client shows of a message of the user: the typed command if the message has it, else
/// its beginning, as in the recap of the terminal, with the attached files by name only. A journal
/// of before does not tell the instructions of a skill from the user's own words.
fn said(message: &str) -> String {
    let typed = shown(message);
    let own = named_files(typed);
    if typed.len() == message.len() && own.chars().count() > history::RECAP_USER_CHARS {
        return history::one_line(&own, history::RECAP_USER_CHARS);
    }
    own
}

/// The end of a message that alone is longer than `limit`; `None` for another update.
fn shortened(mut update: Value, limit: usize) -> Option<Value> {
    let text = update["content"]["text"].as_str()?;
    // An escaped character takes two bytes.
    let mut from = text.len().saturating_sub(limit / 2);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let end = json!(text.get(from..)?);
    update["content"]["text"] = end;
    Some(update)
}

/// The updates that show the conversation of `journal`, without what `/rewind` went back over:
/// the last ones, of at most `limit` bytes.
pub(super) fn replay(journal: &Journal, cwd: &Path, limit: usize) -> Vec<Value> {
    let mut replay = Replay {
        view: View::new(cwd.to_path_buf()),
        updates: Vec::new(),
        calls: HashMap::new(),
        before_turn: 0,
        noted: false,
        open_plan: None,
    };
    for record in journal.branch() {
        match record {
            JournalRecord::Event { event, .. } => replay.event(event),
            JournalRecord::CutAnswer { text, .. } => replay.cut_answer(text),
            JournalRecord::Op {
                op: Op::NewConversation,
                ..
            } => replay.say(AGENT, &format!("> {}", text::NEW_CONVERSATION)),
            _ => {}
        }
    }
    if !journal.warnings.is_empty() {
        let note = crate::text::HISTORY_UNREADABLE_RECORDS;
        replay.say(AGENT, &format!("\n\n> {note}"));
    }
    replay.last(limit)
}

struct Replay {
    view: View,
    updates: Vec<Value>,
    /// Where the update of a call is, by its id.
    calls: HashMap<String, usize>,
    /// How many updates there were before the turn.
    before_turn: usize,
    /// The turn has its note.
    noted: bool,
    /// The call whose plan the user has not approved or sent back.
    open_plan: Option<String>,
}

impl Replay {
    fn event(&mut self, event: &Event) {
        let update = self.view.update(event);
        match event {
            Event::TurnStarted => {
                self.before_turn = self.updates.len();
                self.noted = false;
                self.open_plan = None;
            }
            // Leaving a plan stops the turn too: the call says so.
            Event::TurnInterrupted if self.open_plan.is_none() => self.note(text::STOPPED),
            Event::Question {
                call_id: Some(call_id),
                ..
            } => {
                if let Some(update) = update {
                    self.finished(call_id, &update);
                    self.open_plan = Some(call_id.clone());
                }
            }
            Event::UserMessage { text, attachments } => {
                self.say(
                    USER,
                    &naparnik_core::session::with_attachments(&said(text), attachments),
                );
            }
            Event::AssistantMessage {
                text: answer,
                perhaps_cut,
                tool_calls,
                ..
            } => self.assistant_message(answer, *perhaps_cut, tool_calls),
            Event::ToolCallStarted { call_id, .. } => {
                if let Some(update) = update {
                    self.call(call_id, update);
                }
            }
            Event::ToolCallFinished {
                call_id, status, ..
            }
            | Event::ServerToolResult {
                call_id, status, ..
            } => {
                if *status == CallStatus::Ok {
                    self.open_plan.take_if(|plan| plan == call_id);
                }
                if let Some(update) = update {
                    self.finished(call_id, &update);
                }
            }
            _ => {}
        }
    }

    fn assistant_message(&mut self, answer: &str, perhaps_cut: bool, calls: &[ToolCallInfo]) {
        for call in calls {
            self.calls.remove(&call.id);
        }
        if !answer.trim().is_empty() {
            self.say(AGENT, answer);
            if perhaps_cut {
                self.note(text::PERHAPS_CUT);
            }
        }
    }

    /// What was shown of an answer that was stopped or cut, with the note: whatever ends the turn.
    fn cut_answer(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.say(AGENT, text);
        }
        self.note(text::STOPPED);
    }

    /// The note of how the turn ended, one a turn. Nothing is said of a turn that shows nothing: it
    /// was stopped before its message was sent. The line breaks are for a client that does not keep
    /// two messages in a row apart.
    fn note(&mut self, note: &str) {
        if !self.noted && self.updates.len() > self.before_turn {
            self.noted = true;
            self.say(AGENT, &format!("\n\n> {note}"));
        }
    }

    /// A message; the ids keep two in a row apart.
    fn say(&mut self, kind: &str, text: &str) {
        let text = text.replace("\r\n", "\n");
        let content = json!({"type": "text", "text": sanitize(&text)});
        let id = format!("history-{}", self.updates.len());
        self.updates
            .push(json!({"sessionUpdate": kind, "messageId": id, "content": content}));
    }

    /// One update per call, without its arguments. One that never ended was cut off.
    fn call(&mut self, call_id: &str, mut update: Value) {
        update["status"] = json!("failed");
        if let Some(update) = update.as_object_mut() {
            update.remove("rawInput");
        }
        self.calls.insert(call_id.to_owned(), self.updates.len());
        self.updates.push(update);
    }

    fn finished(&mut self, call_id: &str, end: &Value) {
        let at = self.calls.get(call_id);
        let Some(call) = at.and_then(|at| self.updates.get_mut(*at)) else {
            return;
        };
        for field in ["status", "content"] {
            if let Some(value) = end.get(field) {
                call[field] = value.clone();
            }
        }
    }

    /// The last updates that fit, from a message of the user on if one is among them.
    fn last(mut self, limit: usize) -> Vec<Value> {
        let mut size = 0;
        let fits = |update: &&Value| {
            size += update.to_string().len();
            size <= limit
        };
        let kept = self.updates.iter().rev().take_while(fits).count();
        let cut = self.updates.len() - kept;
        if cut == 0 {
            return self.updates;
        }
        let mut rest = self.updates.split_off(cut);
        if rest.is_empty() {
            let last = self.updates.pop();
            rest.extend(last.and_then(|last| shortened(last, limit)));
        }
        let turn = rest.iter().position(|u| u["sessionUpdate"] == USER);
        rest.drain(..turn.unwrap_or(0));
        self.updates.clear();
        self.say(AGENT, &format!("> {}", text::HISTORY_CUT));
        self.updates.append(&mut rest);
        self.updates
    }
}
