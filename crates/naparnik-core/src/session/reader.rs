//! Reading journals back: one journal, summaries for front ends, recap, retention.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use naparnik_api::Diagnostics;
use serde_json::Value;

use super::SessionState;
use super::archive::{is_archived, keeps, remove_marks};
use super::beginning::{is_input_without_beginning, long_message};
use super::id::{id_of_journal, journal_path, sessions_dir};
use super::writer::{CutAnswer, JOURNAL_VERSION, META_TYPE, STATE_TYPE, SessionMeta, StoppedAt};
use crate::prompts::shown;
use crate::protocol::{Event, Op};
use crate::rewind::{BACKUPS_EXT, Mark};
use crate::text;

/// A summary reads at most this many bytes from the start of a journal (header, first user
/// message, user messages counted).
pub const SUMMARY_HEAD_BYTES: u64 = 256 * 1024;
/// ... and at most this many from its end (the last state line).
pub const SUMMARY_TAIL_BYTES: u64 = 1024 * 1024;

/// How many user messages [`recap`] returns.
pub const RECAP_USER_MESSAGES: usize = 3;

/// A journal that cannot be used at all (a bad middle line is only a [`JournalWarning`]).
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    #[error("{} {}: {source}", text::JOURNAL_READ_FAILED, .path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{} {}: {message}", text::JOURNAL_BAD_HEADER, .path.display())]
    BadHeader { path: PathBuf, message: String },
    #[error("{} {}: {version}", text::JOURNAL_UNSUPPORTED_VERSION, .path.display())]
    UnsupportedVersion { path: PathBuf, version: u32 },
}

/// A line in the middle of a journal that could not be read; it is skipped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{} {line}: {message}", text::JOURNAL_BAD_LINE)]
pub struct JournalWarning {
    /// 1-based line number.
    pub line: usize,
    pub message: String,
}

/// An op, event, `/rewind`, diagnostics or cut answer line of a journal. Nothing is restored from the
/// diagnostics: they are what the service reported about a message. A cut answer is what was shown of
/// one the user stopped or the network cut: for the user only, the model knows what the service has
/// kept.
#[derive(Debug, Clone, PartialEq)]
pub enum JournalRecord {
    Op {
        ts: String,
        op: Op,
    },
    Event {
        ts: String,
        event: Event,
    },
    Mark {
        ts: String,
        mark: Mark,
    },
    Diagnostics {
        ts: String,
        report: Diagnostics,
    },
    CutAnswer {
        ts: String,
        text: String,
        place: StoppedAt,
    },
}

/// A journal read back.
#[derive(Debug, Clone, PartialEq)]
pub struct Journal {
    pub path: PathBuf,
    pub meta: SessionMeta,
    /// Every line but the header and the states, in file order.
    pub records: Vec<JournalRecord>,
    /// The last state line (what resume continues from).
    pub last_state: Option<SessionState>,
    pub warnings: Vec<JournalWarning>,
}

/// What a front end shows about a session in lists.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalSummary {
    pub session_id: String,
    /// RFC 3339, UTC.
    pub created_at: String,
    pub cwd: PathBuf,
    pub project_root: PathBuf,
    /// The server the session was recorded against.
    pub base_url: String,
    /// Of a very long one maybe only the beginning, with the attached files by name.
    pub first_user_message: Option<String>,
    /// Number of user messages (in the part read, see `turns_complete`).
    pub turns: usize,
    /// `false` when the journal is longer than [`SUMMARY_HEAD_BYTES`]: `turns` counts only the
    /// user messages of its beginning.
    pub turns_complete: bool,
    /// No message of the user in the part read, and the line cut at its end is the op of one
    /// without its beginning: a very long first message written by an earlier version.
    pub message_unread: bool,
    pub last_state: Option<SessionState>,
    pub path: PathBuf,
    /// Last write to the journal (file modification time): the session's last activity.
    pub modified: SystemTime,
}

impl JournalSummary {
    /// The session title (`RenameChat`) from the last state line, if the model gave one.
    pub fn title(&self) -> Option<&str> {
        self.last_state
            .as_ref()
            .and_then(|s| s.title.as_deref())
            .filter(|t| !t.trim().is_empty())
    }
}

/// The end of a session shown on resume.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Recap {
    /// The last [`RECAP_USER_MESSAGES`] user messages, oldest first (uncut).
    pub user_messages: Vec<String>,
    /// The text of the last assistant message with text (uncut).
    pub assistant_text: Option<String>,
    /// That message was stopped or cut: its text is what was shown of it.
    pub answer_cut: bool,
}

pub(super) enum Line {
    Meta(SessionMeta),
    State(SessionState),
    Record(JournalRecord),
}

/// Reads a journal. An undecodable last line (torn by a crash mid-write) is ignored; an
/// undecodable line before it becomes a warning with its line number.
pub fn read_journal(path: &Path) -> Result<Journal, JournalError> {
    let bytes = fs::read(path).map_err(|source| JournalError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
    let last_non_empty = lines
        .iter()
        .rposition(|l| !l.iter().all(u8::is_ascii_whitespace));

    let bad_header = |message: String| JournalError::BadHeader {
        path: path.to_path_buf(),
        message,
    };
    let meta = match lines.first().map(|l| parse_line(l)) {
        Some(Ok(Line::Meta(meta))) => meta,
        Some(Ok(_)) => return Err(bad_header(format!("not a {META_TYPE} line"))),
        Some(Err(message)) => return Err(bad_header(message)),
        None => return Err(bad_header("empty file".to_owned())),
    };
    if meta.version > JOURNAL_VERSION {
        return Err(JournalError::UnsupportedVersion {
            path: path.to_path_buf(),
            version: meta.version,
        });
    }

    let mut journal = Journal {
        path: path.to_path_buf(),
        meta,
        records: Vec::new(),
        last_state: None,
        warnings: Vec::new(),
    };
    for (index, raw) in lines.iter().enumerate().skip(1) {
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match parse_line(raw) {
            Ok(Line::Record(record)) => journal.records.push(record),
            Ok(Line::State(state)) => journal.last_state = Some(state),
            Ok(Line::Meta(_)) => journal.warnings.push(JournalWarning {
                line: index + 1,
                message: format!("a second {META_TYPE} line"),
            }),
            Err(_) if Some(index) == last_non_empty => {}
            Err(message) => journal.warnings.push(JournalWarning {
                line: index + 1,
                message,
            }),
        }
    }
    Ok(journal)
}

pub(super) fn parse_line(raw: &[u8]) -> Result<Line, String> {
    let value: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    let Value::Object(mut map) = value else {
        return Err("not a JSON object".to_owned());
    };
    match map.get("type").and_then(Value::as_str) {
        Some(META_TYPE) => {
            return serde_json::from_value(Value::Object(map))
                .map(Line::Meta)
                .map_err(|e| e.to_string());
        }
        Some(STATE_TYPE) => {
            return serde_json::from_value(Value::Object(map))
                .map(Line::State)
                .map_err(|e| e.to_string());
        }
        _ => {}
    }
    let ts = match map.remove("ts") {
        Some(Value::String(ts)) => ts,
        _ => return Err("no \"ts\"".to_owned()),
    };
    if let Some(event) = map.remove("event") {
        let event = serde_json::from_value(event).map_err(|e| e.to_string())?;
        Ok(Line::Record(JournalRecord::Event { ts, event }))
    } else if let Some(op) = map.remove("op") {
        let op = serde_json::from_value(op).map_err(|e| e.to_string())?;
        Ok(Line::Record(JournalRecord::Op { ts, op }))
    } else if let Some(mark) = map.remove("mark") {
        let mark = serde_json::from_value(mark).map_err(|e| e.to_string())?;
        Ok(Line::Record(JournalRecord::Mark { ts, mark }))
    } else if let Some(report) = map.remove("diagnostics") {
        let report = serde_json::from_value(report).map_err(|e| e.to_string())?;
        Ok(Line::Record(JournalRecord::Diagnostics { ts, report }))
    } else if let Some(cut) = map.remove("cut_answer") {
        let CutAnswer { text, place } = serde_json::from_value(cut).map_err(|e| e.to_string())?;
        Ok(Line::Record(JournalRecord::CutAnswer { ts, text, place }))
    } else {
        Err("neither \"event\" nor \"op\"".to_owned())
    }
}

impl Journal {
    /// Every server conversation of the session, in order and without repeats: each
    /// `ConversationStarted` (`/new` leaves the earlier ones behind) and the last state's one.
    pub fn conversations(&self) -> Vec<String> {
        let started = self.records.iter().filter_map(|r| match r {
            JournalRecord::Event {
                event: Event::ConversationStarted { conversation_uuid },
                ..
            } => Some(conversation_uuid.as_str()),
            _ => None,
        });
        let last = self
            .last_state
            .as_ref()
            .and_then(|s| s.conversation_uuid.as_deref());
        let mut all: Vec<String> = Vec::new();
        for uuid in started.chain(last) {
            if !all.iter().any(|u| u == uuid) {
                all.push(uuid.to_owned());
            }
        }
        all
    }

    /// The summary of this journal; `modified` is the file's modification time.
    pub fn summary(&self, modified: SystemTime) -> JournalSummary {
        let users = self.user_messages();
        JournalSummary {
            session_id: self.meta.session_id.clone(),
            created_at: self.meta.created_at.clone(),
            cwd: self.meta.cwd.clone(),
            project_root: self.meta.project_root.clone(),
            base_url: self.meta.base_url.clone(),
            first_user_message: users.first().map(|s| (*s).to_owned()),
            turns: users.len(),
            turns_complete: true,
            message_unread: false,
            last_state: self.last_state.clone(),
            path: self.path.clone(),
            modified,
        }
    }
}

/// Reads the summary of one journal file with bounded reads: the header, the first user message
/// and the user messages of the first [`SUMMARY_HEAD_BYTES`], and the last state line from the
/// last [`SUMMARY_TAIL_BYTES`]; the rest of a long journal is not read.
pub fn summarize(path: &Path) -> Result<JournalSummary, JournalError> {
    let io_error = |source| JournalError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = File::open(path).map_err(io_error)?;
    let metadata = file.metadata().map_err(io_error)?;
    let modified = metadata.modified().unwrap_or_else(|_| SystemTime::now());
    summarize_from(&mut file, metadata.len(), path, modified)
}

/// [`summarize`] over any reader of `len` bytes.
pub(crate) fn summarize_from<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    path: &Path,
    modified: SystemTime,
) -> Result<JournalSummary, JournalError> {
    let io_error = |source| JournalError::Io {
        path: path.to_path_buf(),
        source,
    };
    let bad_header = |message: String| JournalError::BadHeader {
        path: path.to_path_buf(),
        message,
    };
    let head_len = len.min(SUMMARY_HEAD_BYTES);
    let mut head = Vec::new();
    reader
        .by_ref()
        .take(head_len)
        .read_to_end(&mut head)
        .map_err(io_error)?;
    let complete = head_len == len;
    let mut lines: Vec<&[u8]> = head.split(|b| *b == b'\n').collect();
    // The last line of the part read may be cut.
    let cut = if complete { None } else { lines.pop() };
    let meta = match lines.first().map(|l| parse_line(l)) {
        Some(Ok(Line::Meta(meta))) => meta,
        Some(Ok(_)) => return Err(bad_header(format!("not a {META_TYPE} line"))),
        Some(Err(message)) => return Err(bad_header(message)),
        None => return Err(bad_header("empty file".to_owned())),
    };
    if meta.version > JOURNAL_VERSION {
        return Err(JournalError::UnsupportedVersion {
            path: path.to_path_buf(),
            version: meta.version,
        });
    }
    // With their numbers: a rewind names a message by it ([`Journal::branch`]).
    let mut events: Vec<(usize, String)> = Vec::new();
    let mut sent = 0;
    let mut inputs = Vec::new();
    let mut turns_recorded = false;
    let mut last_state = None;
    for raw in lines.iter().skip(1) {
        match parse_line(raw) {
            Ok(Line::Record(JournalRecord::Event {
                event: Event::UserMessage { text },
                ..
            })) => {
                events.push((sent, text));
                sent += 1;
            }
            Ok(Line::Record(JournalRecord::Op {
                op: Op::Rewind(request),
                ..
            })) if request.to.is_some() => events.retain(|(n, _)| *n < request.message),
            Ok(Line::Record(JournalRecord::Event {
                event: Event::TurnStarted,
                ..
            })) => turns_recorded = true,
            Ok(Line::Record(JournalRecord::Op {
                op: Op::UserInput { text },
                ..
            })) => inputs.push(text),
            Ok(Line::State(state)) => last_state = Some(state),
            _ => {}
        }
    }
    if !complete && let Some(state) = tail_state(reader, len).map_err(io_error)? {
        last_state = Some(state);
    }
    // The rule of [`Journal::user_messages`]: inputs only for a journal without turn events (a
    // turn the budget gate refused has `TurnStarted` but no `UserMessage`: it was never sent).
    let mut users = if events.is_empty() && !turns_recorded {
        inputs
    } else {
        events.into_iter().map(|(_, text)| text).collect()
    };
    if users.is_empty()
        && let Some(cut) = cut
    {
        users.extend(long_message(&lines, cut));
    }
    Ok(JournalSummary {
        session_id: meta.session_id,
        created_at: meta.created_at,
        cwd: meta.cwd,
        project_root: meta.project_root,
        base_url: meta.base_url,
        turns: users.len(),
        turns_complete: complete,
        message_unread: users.is_empty() && cut.is_some_and(is_input_without_beginning),
        first_user_message: users.first().map(|text| shown(text).to_owned()),
        last_state,
        path: path.to_path_buf(),
        modified,
    })
}

/// The last state line among the last [`SUMMARY_TAIL_BYTES`] of a journal of `len` bytes.
fn tail_state<R: Read + Seek>(reader: &mut R, len: u64) -> io::Result<Option<SessionState>> {
    let start = len.saturating_sub(SUMMARY_TAIL_BYTES);
    reader.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    reader.take(len - start).read_to_end(&mut tail)?;
    let mut lines: Vec<&[u8]> = tail.split(|b| *b == b'\n').collect();
    if start > 0 {
        // The first line of the part read may be cut.
        lines.remove(0);
    }
    Ok(lines.iter().rev().find_map(|raw| match parse_line(raw) {
        Ok(Line::State(state)) => Some(state),
        _ => None,
    }))
}

/// A journal file found by name, before anything of it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalFile {
    pub path: PathBuf,
    pub session_id: String,
    /// Last write to the journal.
    pub modified: SystemTime,
}

/// The journal files under `<data_dir>/sessions/<YYYY>/<MM>/` by file name and modification
/// time only (no journal is opened), the most recently active first (ties: the newer session id
/// first).
pub fn list_journal_files(data_dir: &Path) -> Vec<JournalFile> {
    let mut found = Vec::new();
    for year in sub_dirs(&sessions_dir(data_dir)) {
        for month in sub_dirs(&year) {
            let Ok(entries) = fs::read_dir(&month) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(id) = id_of_journal(&path).map(str::to_owned) else {
                    continue;
                };
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if !metadata.is_file() {
                    continue;
                }
                found.push(JournalFile {
                    path,
                    session_id: id,
                    modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                });
            }
        }
    }
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| b.session_id.cmp(&a.session_id))
    });
    found
}

/// All readable journals under `<data_dir>/sessions/<YYYY>/<MM>/` ([`summarize`]: bounded reads),
/// the most recently active first (ties: the newer session id first). Unreadable journals and the
/// archived sessions are left out.
pub fn list_sessions(data_dir: &Path) -> Vec<JournalSummary> {
    summaries(data_dir, false)
}

/// The archived sessions only, in the order of [`list_sessions`].
pub fn list_archived_sessions(data_dir: &Path) -> Vec<JournalSummary> {
    summaries(data_dir, true)
}

fn summaries(data_dir: &Path, archived: bool) -> Vec<JournalSummary> {
    list_journal_files(data_dir)
        .into_iter()
        .filter(|f| is_archived(&f.path) == archived)
        .filter_map(|f| summarize(&f.path).ok())
        .collect()
}

fn sub_dirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

/// `true` when two base URLs name the same server (a trailing `/` does not matter).
pub fn same_base_url(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// The most recently active session of `project_root` that has a server conversation to
/// continue (`naparnik --continue`).
pub fn latest_for_project(data_dir: &Path, project_root: &Path) -> Option<JournalSummary> {
    list_sessions(data_dir).into_iter().find(|s| {
        s.project_root == project_root
            && s.last_state
                .as_ref()
                .is_some_and(|st| st.conversation_uuid.is_some())
    })
}

/// The session `id`; `Ok(None)` when `id` is not a session id or has no journal.
pub fn find_session(data_dir: &Path, id: &str) -> Result<Option<JournalSummary>, JournalError> {
    let Some(path) = journal_path(data_dir, id) else {
        return Ok(None);
    };
    if !path.is_file() {
        return Ok(None);
    }
    summarize(&path).map(Some)
}

/// Sessions whose journal was last written more than `keep_days` days before `now`, without the
/// archived ones and those brought back from the archive since then; `keep_days == 0` keeps
/// everything.
pub fn expired_sessions(data_dir: &Path, keep_days: u32, now: SystemTime) -> Vec<JournalSummary> {
    if keep_days == 0 {
        return Vec::new();
    }
    let keep = Duration::from_secs(u64::from(keep_days) * 86_400);
    let Some(cutoff) = now.checked_sub(keep) else {
        return Vec::new();
    };
    // Selected by modification time first: only the expired journals are opened.
    list_journal_files(data_dir)
        .into_iter()
        .filter(|f| f.modified < cutoff && !keeps(&f.path, cutoff))
        .filter_map(|f| summarize(&f.path).ok())
        .collect()
}

/// Removes exactly the given journal files (only `*.jsonl`; anything else is refused with
/// `InvalidInput`). After a removal, the month and year directories of the session layout
/// (`sessions/<YYYY>/<MM>/<id>.jsonl`) are removed when they became empty. The
/// contents kept for `/rewind` (`<id>.files`) go first: without them the journal is still there to
/// try again. Returns the files that could not be removed.
pub fn remove_journal_files(paths: &[PathBuf]) -> Vec<(PathBuf, io::Error)> {
    let mut failed = Vec::new();
    for path in paths {
        if path.extension().and_then(std::ffi::OsStr::to_str) != Some(super::id::JOURNAL_EXT) {
            failed.push((
                path.clone(),
                io::Error::new(io::ErrorKind::InvalidInput, "not a journal file"),
            ));
            continue;
        }
        match remove_backups(path).and_then(|()| fs::remove_file(path)) {
            Ok(()) => {
                // The marks of the archive and the lock file go with their journal (whoever
                // removes it holds the lock here).
                remove_marks(path);
                let _ = fs::remove_file(super::lock::lock_path(path));
                remove_empty_layout_dirs(path);
            }
            Err(e) => failed.push((path.clone(), e)),
        }
    }
    failed
}

/// The directory of the contents kept for `/rewind`, if there is one.
fn remove_backups(journal: &Path) -> io::Result<()> {
    match fs::remove_dir_all(journal.with_extension(BACKUPS_EXT)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// For `.../sessions/<YYYY>/<MM>/<id>.jsonl`: `remove_dir` (fails unless empty) on `<MM>`, then
/// on `<YYYY>`.
fn remove_empty_layout_dirs(journal: &Path) {
    if id_of_journal(journal).is_none() {
        return;
    }
    let Some(month) = journal.parent() else {
        return;
    };
    let Some(year) = month.parent() else {
        return;
    };
    let is_digits = |p: &Path, n: usize| {
        p.file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|s| s.len() == n && s.bytes().all(|b| b.is_ascii_digit()))
    };
    let under_sessions = year
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|n| n == super::id::SESSIONS_DIR);
    if !(is_digits(month, 2) && is_digits(year, 4) && under_sessions) {
        return;
    }
    if fs::remove_dir(month).is_ok() {
        let _ = fs::remove_dir(year);
    }
}
