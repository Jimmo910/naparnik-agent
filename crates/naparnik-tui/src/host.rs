//! What the TUI asks of the program that runs it (`naparnik-cli`): slash commands that need more
//! than the engine's ops (the limits from the server, the tool list, the session list, `git diff`)
//! and the session list for `/resume`. The app sends a [`HostRequest`] as
//! `AppEffect::Host`; the event loop passes it on through a channel; the host answers with a
//! [`HostReply`] that comes back to the app as `AppInput::Host`. The host runs the requests off
//! the loop, so the UI stays responsive while one is being served.

use std::path::PathBuf;

use naparnik_core::config::{ConfigRow, PermissionMode, ThemeName};
use naparnik_core::context_report::LastUsage;
use naparnik_core::loops::LoopsView;
use naparnik_core::rewind::Offer;
use naparnik_core::server_offers::PromptText;
use naparnik_core::slash::CopyWhat;
use naparnik_core::workmate::{Expansion, Invocation};

use crate::input::FileIndex;

/// A request to the host.
#[derive(Debug, Clone, PartialEq)]
pub enum HostRequest {
    /// `/budget`: the limits of the account.
    Budget,
    /// `/tools`: the client tools and the server tools accepted without a question.
    Tools,
    /// `/mcp`: the MCP servers, their state and tool counts.
    Mcp,
    /// `/mcp login <server>`: sign in through the browser; answered with a text that has the address
    /// and, when it is over, with [`HostReply::SignInEnded`]. Other requests go on meanwhile.
    McpLogin(String),
    /// Give the running sign-in up.
    McpLoginStop,
    /// `/mcp logout <server>`: forget the sign-in. Answered with [`HostReply::SignOutEnded`].
    McpLogout(String),
    /// `/mcp resources [server]`; answered with a text.
    McpResources(Option<String>),
    /// `/server:prompt args`: ask the MCP server for the text; answered with [`HostReply::Prompt`] of
    /// the same `id`. Other requests go on meanwhile.
    Prompt {
        id: u64,
        call: Invocation,
    },
    /// Stop preparing the message: drop the MCP prompt request or cancel the skill's tools.
    PromptStop,
    /// `/hooks`: the hooks, where they are from and whether they run.
    Hooks,
    /// `/theme`: write the chosen theme into the user settings; answered with a text.
    SaveTheme(ThemeName),
    /// `/config`: set `set` (a name and a value) in the user settings, then answer with
    /// [`HostReply::Config`]; `list`: with the rows of the list.
    Config {
        set: Option<(String, String)>,
        list: bool,
    },
    /// `/sessions`: the table of saved sessions.
    Sessions,
    /// `/status [all]`: the session with what the app knows of it.
    Status(StatusSnapshot),
    /// `/agents`: whether the agents of the project ask, and the agents from files.
    Agents,
    /// `/memory`: the rule files ([`HostReply::RuleFiles`]); with a text, a line for the user's own
    /// one, answered with a text.
    Memory(String),
    /// `/trust yes` and `/trust no`; answered with a text.
    Trust(String),
    /// `/trust`: the question about the settings as they are now ([`HostReply::Trust`]).
    TrustQuestion,
    /// The answer to the last [`HostReply::Trust`]; the question comes again when the settings
    /// are no longer the ones it showed.
    TrustAnswer(bool),
    /// `/diff stat`: `git diff --stat` of the project.
    Diff,
    /// `/diff`: the changes by file; answered with [`HostReply::Diff`].
    DiffFiles,
    /// `/fork`: a new branch of the session; answered with [`HostReply::Forked`].
    Fork,
    /// `/export [file]`: the conversation as Markdown; empty: the default name.
    Export(String),
    /// `/copy`: put the last answer or code block on the clipboard; answered with
    /// [`HostReply::CopiedLast`].
    CopyLast(CopyWhat),
    /// `/context [all]`: the parts of the context, with the numbers of the last answer in it.
    Context {
        all: bool,
        usage: Option<LastUsage>,
    },
    /// `/resume`: the sessions of the project that can be resumed (most recent first).
    ResumeList,
    /// Del in the `/resume` list, confirmed: delete the session; answered with
    /// [`HostReply::SessionGone`] or [`HostReply::SessionKept`].
    DeleteSession(PathBuf),
    /// Ctrl+A there: put it into the archive; answered the same way. The journal of the row
    /// names the session: the id in its header may be that of another one.
    ArchiveSession(PathBuf),
    /// `/rewind`: the messages of the session that can be gone back to.
    RewindList,
    /// What going back to this message ([`RewindEntry::message`]) means.
    RewindOffer(usize),
    /// Run the `!tool(...)` calls of a `.workmate` skill ([`Expansion::tool_calls`]) through the
    /// session's permission policy; answered with [`HostReply::SkillResults`] of the same `id`.
    SkillTools {
        id: u64,
        expansion: Expansion,
    },
    /// Put the text the user selected with the mouse on the clipboard; answered with
    /// [`HostReply::Copied`].
    Copy(String),
    FilesForMessage(FileRequest),
}

/// Paths and questions are private to the host and its current screen.
#[derive(Clone, PartialEq, Eq)]
pub enum FileRequest {
    Inspect {
        id: u64,
        path: String,
    },
    Command(naparnik_core::slash::FileCommand),
    Answer(bool),
    Send {
        message: String,
        typed: Option<String>,
    },
    Cancel,
    Delivered(Vec<naparnik_core::protocol::AttachmentMeta>),
    Recover,
}

#[derive(Clone, PartialEq, Eq)]
pub enum FileReply {
    Inspected {
        id: u64,
        result: Result<String, &'static str>,
    },
    Question(String),
    Draft {
        marks: Vec<String>,
        report: Result<Option<String>, String>,
    },
}

impl std::fmt::Debug for FileRequest {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("FileRequest(..)")
    }
}

impl std::fmt::Debug for FileReply {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("FileReply(..)")
    }
}

/// What a front end knows for `/status`.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusSnapshot {
    pub session_id: Option<String>,
    pub conversation: Option<String>,
    pub context_percent: Option<f64>,
    pub mode: PermissionMode,
    pub loops: Option<LoopsView>,
    /// `/status all`.
    pub all: bool,
    /// Columns of the screen.
    pub width: u16,
}

/// What `/config` shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigAnswer {
    /// The list; empty: none was asked for.
    pub rows: Vec<ConfigRow>,
    /// The name and value that were saved.
    pub set: Option<(String, String)>,
    /// What to say about a change.
    pub said: Option<Result<String, String>>,
}

/// The host's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostReply {
    /// `/config`.
    Config(ConfigAnswer),
    /// Text to print into the history (control characters are escaped by the app).
    Text(String),
    /// An error message to print.
    Error(String),
    /// The end of a [`HostRequest::McpLogin`]: what to say about it.
    SignInEnded(Result<String, String>),
    /// The end of one [`HostRequest::McpLogout`].
    SignOutEnded {
        server: String,
        end: Result<String, String>,
    },
    /// The MCP servers have sent the rest of their lists, which nobody waited for: the completions follow.
    /// The host sends it unasked.
    OffersChanged,
    /// The trust question to show and the answer saved for these settings, if any.
    Trust {
        question: String,
        current: Option<bool>,
    },
    /// The answer to [`HostRequest::ResumeList`].
    ResumeList(Vec<ResumeEntry>),
    /// The session is deleted or archived: it leaves the list, `note` says what was done.
    SessionGone {
        path: PathBuf,
        note: String,
    },
    /// The session stays where it was: `why` says it.
    SessionKept {
        path: PathBuf,
        why: String,
    },
    /// The answer to [`HostRequest::RewindList`], the newest message first.
    RewindList(Vec<RewindEntry>),
    /// The answer to [`HostRequest::RewindOffer`].
    RewindOffer(Box<Offer>),
    /// The answer to `/memory`: the list as a text and the files to choose from.
    RuleFiles {
        report: String,
        files: Vec<RuleEntry>,
    },
    /// The answer to [`HostRequest::DiffFiles`]: the patch and the untracked files.
    Diff {
        patch: String,
        untracked: Vec<String>,
    },
    /// The answer to [`HostRequest::Fork`]: the branch to switch to and the lines to show.
    Forked {
        entry: ResumeEntry,
        note: String,
    },
    /// The results of [`HostRequest::SkillTools`] in call order, and the warnings.
    SkillResults {
        id: u64,
        results: Vec<String>,
        warnings: Vec<String>,
    },
    /// The end of the [`HostRequest::Prompt`] with this `id`: the text of the server, or an error.
    Prompt {
        id: u64,
        end: Result<PromptText, String>,
    },
    /// The project's files for `@` completion ([`crate::input::scan_files`]); the host sends it
    /// unasked when the TUI starts.
    Files(FileIndex),
    FilesForMessage(FileReply),
    /// The answer to [`HostRequest::Copy`].
    Copied(Copied),
    /// The answer to [`HostRequest::CopyLast`]: where the text went and what to say about it.
    CopiedLast {
        copied: Copied,
        warning: Option<String>,
    },
}

/// Where the copied text went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copied {
    /// The system's clipboard has it.
    Done,
    /// The system has no way here (a remote session, no clipboard program): the terminal is to
    /// take this text (OSC 52). Whether it does is not reported back.
    ByTerminal(String),
    /// Nothing took it; why.
    Failed(String),
}

/// A message `/rewind` offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindEntry {
    /// [`naparnik_core::rewind::Point::message`].
    pub message: usize,
    /// One line for the list: time, changed files, the message.
    pub label: String,
}

/// A rule file `/memory` offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleEntry {
    /// Path, kind and size on one line.
    pub label: String,
    pub path: PathBuf,
}

/// A session `/resume` offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeEntry {
    pub session_id: String,
    /// Its journal.
    pub path: PathBuf,
    /// One line for the list: date, turns, first message.
    pub label: String,
    /// What typing in the list searches: the title and the first message.
    pub search: String,
}
