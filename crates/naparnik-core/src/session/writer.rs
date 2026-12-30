//! The journal file: header, op/event lines and state lines, written append-only.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use naparnik_api::Diagnostics;
use serde::{Deserialize, Serialize};

use super::beginning::beginning;
use super::id::{journal_path, new_session_id_at};
use super::time::format_rfc3339;
use super::{JournalSink, SessionState};
use crate::protocol::{Event, Op};
use crate::rewind::Mark;

/// The journal format version written in the header.
pub const JOURNAL_VERSION: u32 = 1;
/// The journal keeps at most this many bytes of an unfinished answer, its beginning. Even with
/// every character escaped the line is shorter than
/// [`SUMMARY_TAIL_BYTES`](super::SUMMARY_TAIL_BYTES): no state line follows it, and the lists of
/// sessions must still find the one before.
pub const CUT_ANSWER_BYTES: usize = 128 * 1024;
/// `type` of the header line.
pub(crate) const META_TYPE: &str = "session_meta";
/// `type` of a state line.
pub(crate) const STATE_TYPE: &str = "state";

/// The first line of a journal (`{"type":"session_meta", ...}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub version: u32,
    pub session_id: String,
    /// RFC 3339, UTC.
    pub created_at: String,
    pub cwd: PathBuf,
    pub project_root: PathBuf,
    pub base_url: String,
    pub program_version: String,
    /// The label at creation. Version 1 journals may predate this setting.
    #[serde(default = "crate::config::default_account")]
    pub account: String,
}

impl SessionMeta {
    /// The header of a new session started now: a fresh id, this program's version.
    pub fn new(cwd: PathBuf, project_root: PathBuf, base_url: String) -> Self {
        Self::at(SystemTime::now(), cwd, project_root, base_url)
    }

    /// The header of a new session started at `time`.
    pub fn at(time: SystemTime, cwd: PathBuf, project_root: PathBuf, base_url: String) -> Self {
        Self {
            version: JOURNAL_VERSION,
            session_id: new_session_id_at(time),
            created_at: format_rfc3339(time),
            cwd,
            project_root,
            base_url,
            program_version: crate::VERSION.to_owned(),
            account: crate::config::default_account(),
        }
    }
}

#[derive(Serialize)]
struct MetaLine<'a> {
    r#type: &'static str,
    #[serde(flatten)]
    meta: &'a SessionMeta,
}

#[derive(Serialize)]
struct StateLine<'a> {
    r#type: &'static str,
    #[serde(flatten)]
    state: &'a SessionState,
}

#[derive(Serialize)]
struct OpLine<'a> {
    ts: &'a str,
    /// Of a long message ([`beginning`]). It stands before `op`, and it is a field and not a line of
    /// its own because the earlier versions of the program skip a field they do not know without a
    /// warning.
    #[serde(skip_serializing_if = "Option::is_none")]
    begins: Option<String>,
    op: &'a Op,
}

#[derive(Serialize)]
struct EventLine<'a> {
    ts: &'a str,
    event: &'a Event,
}

#[derive(Serialize)]
struct MarkLine<'a> {
    ts: &'a str,
    mark: &'a Mark,
}

#[derive(Serialize)]
struct DiagnosticsLine<'a> {
    ts: &'a str,
    diagnostics: &'a Diagnostics,
}

/// Where in the conversation an answer was stopped by the user or cut by the network or an error.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoppedAt {
    /// The last message the program knew then: the next one is sent under it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf: Option<String>,
    /// The uuid the service announced for the answer, if it had begun.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The server calls of the message `leaf` that were accepted and had no result yet: the service
    /// runs them all the same and saves the result under `leaf`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<String>,
}

/// An answer that was stopped or cut: what was shown of it, and its place.
#[derive(Serialize, Deserialize)]
pub(super) struct CutAnswer {
    pub(super) text: String,
    #[serde(flatten)]
    pub(super) place: StoppedAt,
}

#[derive(Serialize)]
struct CutAnswerLine<'a> {
    ts: &'a str,
    cut_answer: CutAnswer,
}

/// Writes a session journal: one `write` and one `flush` per line, nothing is ever rewritten.
///
/// Errors are returned to the caller (the engine turns the first one into a warning and stops
/// journaling, see [`JournalSink`]).
pub struct JournalWriter<W: Write + Send = File> {
    out: W,
    path: Option<PathBuf>,
    clock: fn() -> SystemTime,
}

impl JournalWriter<File> {
    /// Creates the journal of a new session at `<data_dir>/sessions/<YYYY>/<MM>/<id>.jsonl`
    /// (directories 0700 and the file 0600 on Unix) and writes the header.
    pub fn create(data_dir: &Path, meta: &SessionMeta) -> io::Result<Self> {
        let path = journal_path(data_dir, &meta.session_id).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not a session id: {}", meta.session_id),
            )
        })?;
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let mut options = OpenOptions::new();
        options.append(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        let mut writer = Self::from_writer(file);
        writer.path = Some(path);
        writer.write_line(&MetaLine {
            r#type: META_TYPE,
            meta,
        })?;
        Ok(writer)
    }

    /// Opens an existing journal to continue it (resume). Writes only a `\n` when the file does
    /// not end with one (a line torn by a crash), so the next line starts on its own.
    pub fn append(path: &Path) -> io::Result<Self> {
        let mut file = OpenOptions::new().read(true).append(true).open(path)?;
        let len = file.metadata()?.len();
        if len > 0 {
            let mut last = [0u8; 1];
            file.seek(SeekFrom::Start(len - 1))?;
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                // Append mode writes at the end whatever the position.
                file.write_all(b"\n")?;
                file.flush()?;
            }
        }
        let mut writer = Self::from_writer(file);
        writer.path = Some(path.to_path_buf());
        Ok(writer)
    }
}

impl<W: Write + Send> JournalWriter<W> {
    /// A journal over any writer (no header is written).
    pub fn from_writer(out: W) -> Self {
        Self {
            out,
            path: None,
            clock: SystemTime::now,
        }
    }

    /// The journal file, when the writer was made by [`JournalWriter::create`] or
    /// [`JournalWriter::append`].
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The underlying writer.
    pub fn into_inner(self) -> W {
        self.out
    }

    #[cfg(test)]
    pub(crate) fn with_clock(mut self, clock: fn() -> SystemTime) -> Self {
        self.clock = clock;
        self
    }

    fn now(&self) -> String {
        format_rfc3339((self.clock)())
    }

    fn write_line<T: Serialize>(&mut self, line: &T) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(line).map_err(io::Error::other)?;
        bytes.push(b'\n');
        self.out.write_all(&bytes)?;
        self.out.flush()
    }
}

impl<W: Write + Send> JournalSink for JournalWriter<W> {
    fn op(&mut self, op: &Op) -> io::Result<()> {
        match op {
            Op::UserInput { .. }
            | Op::UserCommand { .. }
            | Op::Approval { .. }
            | Op::SetMode { .. }
            | Op::Compact { .. }
            | Op::Rewind(_)
            | Op::AddDir { .. }
            | Op::NewConversation
            | Op::Rename { .. } => {
                let ts = self.now();
                let begins = beginning(op);
                self.write_line(&OpLine {
                    ts: &ts,
                    begins,
                    op,
                })
            }
            Op::Typed { .. }
            | Op::SubmitAttachments
            | Op::BudgetRead(_)
            | Op::Interrupt
            | Op::FinishAgents
            | Op::AgentsAsk
            | Op::Conclude { .. }
            | Op::Btw { .. }
            | Op::Shutdown => Ok(()),
        }
    }

    fn event(&mut self, event: &Event) -> io::Result<()> {
        if matches!(
            event,
            Event::AttachmentProgress { .. }
                | Event::TextDelta { .. }
                | Event::ReasoningDelta { .. }
                | Event::ToolOutputDelta { .. }
        ) {
            return Ok(());
        }
        let ts = self.now();
        self.write_line(&EventLine { ts: &ts, event })
    }

    fn mark(&mut self, mark: &Mark) -> io::Result<()> {
        let ts = self.now();
        self.write_line(&MarkLine { ts: &ts, mark })
    }

    fn diagnostics(&mut self, diagnostics: &Diagnostics) -> io::Result<()> {
        let ts = self.now();
        self.write_line(&DiagnosticsLine {
            ts: &ts,
            diagnostics,
        })
    }

    fn cut_answer(&mut self, text: &str, place: &StoppedAt) -> io::Result<()> {
        let ts = self.now();
        let mut kept = text[..text.floor_char_boundary(CUT_ANSWER_BYTES)].to_owned();
        if kept.len() < text.len() {
            kept.push('…');
        }
        self.write_line(&CutAnswerLine {
            ts: &ts,
            cut_answer: CutAnswer {
                text: kept,
                place: place.clone(),
            },
        })
    }

    fn state(&mut self, state: &SessionState) -> io::Result<()> {
        self.write_line(&StateLine {
            r#type: STATE_TYPE,
            state,
        })
    }
}

/// `create_dir_all` with mode 0700 for the directories it makes (Unix).
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}
