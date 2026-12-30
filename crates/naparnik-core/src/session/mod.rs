//! Sessions: the JSONL journal of a session and what resume needs from it
//! (`docs/ARCHITECTURE.md` "Сессии").
//!
//! The engine writes through [`JournalSink`]; [`JournalWriter`] is the file implementation,
//! [`read_journal`] and the listing helpers read journals back for resume and front ends.

use std::path::PathBuf;

use naparnik_api::Diagnostics;
use serde::{Deserialize, Serialize};

mod archive;
mod beginning;
mod branch;
mod check;
mod export;
mod fork;
mod id;
mod lock;
mod reader;
#[cfg(test)]
mod tests;
pub(crate) mod text;
mod time;
mod writer;

pub use archive::{
    ARCHIVE_EXT, RESTORED_EXT, archive, archive_path, expired_sessions, is_archived,
    list_archived_sessions, list_sessions, restored_path, still_expired, unarchive,
};
pub use branch::{AnswerEnd, RECAP_USER_MESSAGES, Recap, recap, with_attachments};
pub use check::check_journals;
pub use export::{last_answer, last_code_block, markdown};
pub use fork::{
    conversation_in_use, fork_journal, fork_journal_for_account, fork_journal_with_report,
};
pub use id::{
    JOURNAL_EXT, SESSIONS_DIR, is_session_id, journal_path, new_session_id, new_session_id_at,
    sessions_dir,
};
pub use lock::{LOCK_EXT, LockError, LockInfo, SessionLock, lock_path};
pub use reader::{
    Journal, JournalError, JournalFile, JournalRecord, JournalSummary, JournalWarning,
    SUMMARY_HEAD_BYTES, SUMMARY_TAIL_BYTES, find_session, latest_for_project, list_journal_files,
    read_journal, remove_journal_files, same_base_url, summarize,
};
pub use time::{format_compact, format_rfc3339};
pub use writer::{
    CUT_ANSWER_BYTES, JOURNAL_VERSION, JournalWriter, SessionMeta, StoppedAt, create_private_dir,
};

pub use crate::prompts::shown;

use crate::config::PermissionMode;
use crate::protocol::{Event, Op};
use crate::rewind::Mark;

/// A tool call of the leaf assistant message that has no answer yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCall {
    pub id: String,
    pub name: String,
}

/// A result we will not resend, to mention with the next question on this branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnconfirmedCall {
    pub id: String,
    pub name: String,
    /// A short path or command, if the tool had one.
    pub detail: Option<String>,
    /// The journal had a start but no finish, so even execution is uncertain.
    pub uncertain: bool,
}

/// The engine state a resume needs; written as a `{"type": "state", ...}` line whenever it
/// changes. The last such line of a journal wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionState {
    pub conversation_uuid: Option<String>,
    pub leaf_uuid: Option<String>,
    pub pending_calls: Vec<PendingCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconfirmed_calls: Vec<UnconfirmedCall>,
    pub preamble_due: bool,
    pub mode: PermissionMode,
    /// The title of the conversation (`RenameChat` or `/rename`); shown in the session lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Directories the user added to the project (resolved); a resume asks about them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_dirs: Vec<PathBuf>,
}

/// Where the engine writes the session journal. A write error is returned once; the engine then
/// emits one `Event::Warning` and stops calling the sink for the rest of the session.
pub trait JournalSink: Send {
    /// A user-originated op (UserInput, Approval, SetMode, Compact, Rewind, AddDir,
    /// NewConversation, Rename).
    fn op(&mut self, op: &Op) -> std::io::Result<()>;
    /// An event; the sink itself skips `TextDelta`, `ReasoningDelta` and
    /// `ToolOutputDelta`.
    fn event(&mut self, event: &Event) -> std::io::Result<()>;
    /// What `/rewind` needs ([`crate::rewind`]); a sink may ignore it.
    fn mark(&mut self, _mark: &Mark) -> std::io::Result<()> {
        Ok(())
    }
    /// What the service reported about a message; a sink may ignore it.
    fn diagnostics(&mut self, _diagnostics: &Diagnostics) -> std::io::Result<()> {
        Ok(())
    }
    /// The user stopped an answer, or the network or an error of the service cut it: `text` is what
    /// was shown of it, maybe nothing. A sink may ignore it.
    fn cut_answer(&mut self, _text: &str, _place: &StoppedAt) -> std::io::Result<()> {
        Ok(())
    }
    /// The engine state after a change.
    fn state(&mut self, state: &SessionState) -> std::io::Result<()>;
}
