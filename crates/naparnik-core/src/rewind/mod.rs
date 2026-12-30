//! `/rewind`: going back to before an earlier message of the user, in the conversation, in the
//! files the program changed, or in both.
//!
//! Everything it needs is in the session journal ([`Mark`] lines) and next to it ([`Backups`]):
//!
//! - [`Mark::Point`] says where on the server's message tree a message of the user was put. A
//!   message sent later under the same parent starts a new branch, and the model knows only that
//!   branch; the first message of a conversation is replaced by a new conversation.
//! - [`Mark::Before`] and [`Mark::After`] are the states of a file around a change by
//!   `edit_file`, `write_file` or `apply_agent_patch`; the bytes are in [`Backups`]. What commands
//!   change is not recorded.
//!
//! A compaction does not get in the way: it leaves the tree as it is (`docs/NAPARNIK_API.md`).
//!
//! A front end reads the journal ([`points`], [`Offer::new`]), lets the user choose and sends
//! [`crate::protocol::Op::Rewind`]; the engine carries it out between turns and journals it, so a
//! resume and the lists follow the branch that is left ([`crate::session::Journal::branch`]).

mod backups;
#[cfg(test)]
mod tests;
pub(crate) mod text;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use backups::{BACKUPS_EXT, Backups, MAX_FILE_BYTES, MAX_SESSION_BYTES, NotRestored};

use crate::prompts::shown;
use crate::protocol::{CallStatus, Event, Op};
use crate::session::JournalRecord;

/// What a file is like at some moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileState {
    /// There is no such file.
    Absent,
    File {
        sha256: String,
        /// The permission bits (Unix).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    /// No verified version. The path is not a regular file, is unreadable, is a secret,
    /// exceeds a backup limit, or changed during an atomic edit with an unknown outcome.
    NotCovered,
}

/// A line of the journal only `/rewind` reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Mark {
    /// The last [`Event::UserMessage`] is about to be sent under `parent`.
    Point(Place),
    /// Before an edit or a rewind. Only the first in a turn needs a saved copy.
    Before { path: PathBuf, state: FileState },
    /// After a change.
    After { path: PathBuf, state: FileState },
}

/// A place in the server's message tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub conversation: String,
    /// The message to continue from; `None`: the beginning, so a new conversation.
    pub parent: Option<String>,
    /// The environment preamble was due there; otherwise the branch above has it.
    pub preamble: bool,
}

impl Place {
    /// The conversation that goes on from here; `None`: a new one starts.
    pub fn conversation(&self) -> Option<String> {
        self.parent.as_ref()?;
        Some(self.conversation.clone())
    }
}

/// What [`Op::Rewind`] does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// [`Point::message`].
    pub message: usize,
    /// Where the conversation goes on; `None`: only the files go back.
    pub to: Option<Place>,
    pub files: Vec<FileChange>,
}

/// A file to put back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: PathBuf,
    /// What the user was asked about: a file that is different by then is left alone.
    pub now: FileState,
    pub then: FileState,
}

/// A message `/rewind` can go back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Point {
    /// Which [`Event::UserMessage`] of the journal it is, from 0.
    pub message: usize,
    /// RFC 3339, UTC.
    pub ts: String,
    /// As the user typed it: of a `/review` only that line, without the instruction.
    pub text: String,
    pub place: Place,
    /// How many files its turn changed.
    pub changed: usize,
}

/// The messages that can be gone back to, oldest first: those of the branch that is left after
/// earlier rewinds.
pub fn points(records: &[JournalRecord]) -> Vec<Point> {
    let mut points: Vec<Point> = Vec::new();
    let mut sent = Sent::default();
    // The files of the running turn; `None`: what follows is not a turn's.
    let mut turn: Option<Turn<'_>> = None;
    for record in records {
        if let Some(point) = sent.see(record) {
            points.push(point);
            turn = Some(Turn::default());
            continue;
        }
        match record {
            JournalRecord::Mark { mark, .. } => {
                if let (Some(turn), Some(point)) = (&mut turn, points.last_mut()) {
                    // The same message again: its conversation was gone, it went to a new one.
                    if let Mark::Point(place) = mark {
                        point.place = place.clone();
                    }
                    turn.see(mark);
                    point.changed = turn.changed();
                }
            }
            JournalRecord::Event {
                event:
                    Event::ToolCallFinished {
                        status: CallStatus::Error | CallStatus::Rejected,
                        ..
                    },
                ..
            } => {
                if let (Some(turn), Some(point)) = (&mut turn, points.last_mut()) {
                    turn.failed();
                    point.changed = turn.changed();
                }
            }
            JournalRecord::Op {
                op: Op::Rewind(request),
                ..
            } => {
                turn = None;
                if request.to.is_some() {
                    points.retain(|p| p.message < request.message);
                }
            }
            _ => {}
        }
    }
    points
}

/// Finds the messages that were sent among the records.
#[derive(Default)]
struct Sent<'a> {
    messages: usize,
    last: Option<(&'a str, &'a str)>,
}

impl<'a> Sent<'a> {
    /// `Some` at a [`Mark::Point`].
    fn see(&mut self, record: &'a JournalRecord) -> Option<Point> {
        match record {
            JournalRecord::Event {
                ts,
                event: Event::UserMessage { text, .. },
            } => {
                self.messages += 1;
                self.last = Some((ts, shown(text)));
                None
            }
            JournalRecord::Mark {
                mark: Mark::Point(place),
                ..
            } => {
                let (ts, text) = self.last.take()?;
                Some(Point {
                    message: self.messages.checked_sub(1)?,
                    ts: ts.to_owned(),
                    text: text.to_owned(),
                    place: place.clone(),
                    changed: 0,
                })
            }
            _ => None,
        }
    }
}

/// The first and the last state of each file of a turn.
#[derive(Default)]
struct Turn<'a>(BTreeMap<&'a Path, (&'a FileState, Option<&'a FileState>)>);

impl<'a> Turn<'a> {
    fn see(&mut self, mark: &'a Mark) {
        match mark {
            Mark::Before { path, state } => {
                self.0.entry(path).or_insert((state, None));
            }
            Mark::After { path, state } => {
                if let Some((_, after)) = self.0.get_mut(path.as_path()) {
                    *after = Some(state);
                }
            }
            Mark::Point(_) => {}
        }
    }

    /// Edits run in order. A failed or interrupted call leaves only confirmed changes
    /// (including partial patches). A journal cut before the result still counts the attempt.
    fn failed(&mut self) {
        self.0.retain(|_, (_, after)| after.is_some());
    }

    fn changed(&self) -> usize {
        // An After mark can record a change even when neither version can be restored.
        self.0
            .values()
            .filter(|(b, a)| **b == FileState::NotCovered || *a != Some(*b))
            .count()
    }
}

/// What going back to a message means for the files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FilePlan {
    /// Files that are as the program left them.
    pub changes: Vec<FileChange>,
    /// Files something else has changed since: overwritten only when the user says so.
    pub conflicts: Vec<FileChange>,
    /// Files whose earlier content was not kept.
    pub not_covered: Vec<PathBuf>,
}

/// The files changed since `message` was sent; `now` tells what a file is like at present.
pub fn plan(
    records: &[JournalRecord],
    message: usize,
    now: impl Fn(&Path) -> FileState,
) -> FilePlan {
    let mut sent = Sent::default();
    let mut since = false;
    let mut then: BTreeMap<&Path, &FileState> = BTreeMap::new();
    let mut last: BTreeMap<&Path, &FileState> = BTreeMap::new();
    let mut written: BTreeMap<&Path, &FileState> = BTreeMap::new();
    let mut intervening = BTreeSet::new();
    for record in records {
        if let Some(point) = sent.see(record) {
            since |= point.message == message;
        }
        match record {
            JournalRecord::Mark {
                mark: Mark::Before { path, state },
                ..
            } if since => {
                // A later successful edit can include somebody else's work.
                let path = path.as_path();
                if let Some(previous) = last.insert(path, state)
                    && (previous != state || *state == FileState::NotCovered)
                {
                    intervening.insert(path);
                }
                then.entry(path).or_insert(state);
            }
            JournalRecord::Mark {
                mark: Mark::After { path, state },
                ..
            } if since => {
                last.insert(path, state);
                written.insert(path, state);
            }
            _ => {}
        }
    }
    let mut plan = FilePlan::default();
    for (path, then) in then {
        if *then == FileState::NotCovered {
            plan.not_covered.push(path.to_owned());
            continue;
        }
        let now = now(path);
        if now == *then {
            continue;
        }
        let ours = now != FileState::NotCovered
            && !intervening.contains(path)
            && written.get(path) == Some(&&now);
        let change = FileChange {
            path: path.to_owned(),
            now,
            then: then.clone(),
        };
        if ours {
            plan.changes.push(change);
        } else {
            plan.conflicts.push(change);
        }
    }
    plan
}

/// What goes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Both,
    Conversation,
    Files,
}

impl Choice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Both => text::REWIND_BOTH,
            Self::Conversation => text::REWIND_CONVERSATION,
            Self::Files => text::REWIND_FILES,
        }
    }

    pub fn conversation(self) -> bool {
        self != Self::Files
    }

    pub fn files(self) -> bool {
        self != Self::Conversation
    }

    /// The final notice or the refusal of this rewind. A file warning or a notice from
    /// a background command may arrive first.
    pub fn is_reply(self, event: &Event) -> bool {
        match event {
            Event::Warning { message } => message == text::REWIND_BUSY,
            Event::Notice { message } => text::is_rewound(message, self.conversation()),
            _ => false,
        }
    }
}

/// What both front ends show about going back to `point`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub point: Point,
    pub plan: FilePlan,
    /// Paths are shown relative to it.
    root: PathBuf,
}

/// Only the summary is shortened. Questions name every file covered by the answer.
const SUMMARY_FILES: usize = 5;

impl Offer {
    /// `project_root`: files under it are shown relative to it.
    pub fn new(point: Point, plan: FilePlan, project_root: &Path) -> Self {
        let root = std::fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_owned());
        Self { point, plan, root }
    }

    /// The choices that make sense here: the files only when some would change.
    pub fn choices(&self) -> Vec<Choice> {
        if self.plan.changes.is_empty() && self.plan.conflicts.is_empty() {
            return vec![Choice::Conversation];
        }
        vec![Choice::Both, Choice::Conversation, Choice::Files]
    }

    /// `choice` needs at least one more answer.
    pub fn asks(&self, choice: Choice) -> bool {
        choice.files()
            && (!self.plan.conflicts.is_empty()
                || self.plan.changes.iter().any(|c| self.outside(c)))
    }

    fn outside(&self, change: &FileChange) -> bool {
        change.path.has_root() && !change.path.starts_with(&self.root)
    }

    fn candidates(&self, overwrite: bool) -> impl Iterator<Item = &FileChange> {
        let conflicts = self.plan.conflicts.iter().filter(move |_| overwrite);
        self.plan.changes.iter().chain(conflicts)
    }

    /// Lines under the choices: the files, what is not covered.
    pub fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        let changes = self.plan.changes.iter().chain(&self.plan.conflicts);
        self.summary(text::REWIND_WILL_CHANGE, changes.map(|c| &c.path), &mut out);
        let not_covered = self.plan.not_covered.iter();
        self.summary(text::REWIND_NOT_COVERED, not_covered, &mut out);
        out.push(text::REWIND_COMMANDS.to_owned());
        out
    }

    /// The question about the files something else has changed.
    pub fn conflict_lines(&self) -> Vec<String> {
        self.question(text::REWIND_CONFLICTS, self.plan.conflicts.iter())
    }

    /// A separate question, excluding any conflicts the user has already declined.
    pub fn outside_lines(&self, overwrite: bool) -> Vec<String> {
        let files = self.candidates(overwrite).filter(|c| self.outside(c));
        self.question(text::REWIND_OUTSIDE, files)
    }

    fn question<'a>(
        &self,
        title: &str,
        files: impl Iterator<Item = &'a FileChange>,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for file in files {
            if out.is_empty() {
                out.push(title.to_owned());
            }
            out.push(self.file_line(&file.path));
        }
        out
    }

    fn file_line(&self, path: &Path) -> String {
        let shown = path.strip_prefix(&self.root).unwrap_or(path);
        format!("  {}", shown.display())
    }

    fn summary<'a>(
        &self,
        title: &str,
        paths: impl Iterator<Item = &'a PathBuf>,
        out: &mut Vec<String>,
    ) {
        let paths: Vec<_> = paths.collect();
        if paths.is_empty() {
            return;
        }
        out.push(title.to_owned());
        for path in paths.iter().take(SUMMARY_FILES) {
            out.push(self.file_line(path));
        }
        if paths.len() > SUMMARY_FILES {
            let more = text::rewind_more(paths.len() - SUMMARY_FILES);
            out.push(format!("  {more}"));
        }
    }

    /// A conflict outside the active project needs both answers to be yes.
    pub fn request(&self, choice: Choice, overwrite: bool, outside: bool) -> Op {
        let mut files = Vec::new();
        if choice.files() {
            let chosen = self
                .candidates(overwrite)
                .filter(|c| outside || !self.outside(c));
            files.extend(chosen.cloned());
        }
        Op::Rewind(Box::new(Request {
            message: self.point.message,
            to: choice.conversation().then(|| self.point.place.clone()),
            files,
        }))
    }
}
