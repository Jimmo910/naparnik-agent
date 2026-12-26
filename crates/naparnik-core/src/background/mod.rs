//! Commands that run in the background (`run_command` with `background: true`, Ctrl+B): the list
//! one session keeps of them. No processes here: the tools (`naparnik-tools`, `command::execute`)
//! start and stop them and write into their [`Job`]s, the front ends and the engine read.
//!
//! - One [`Background`] per interactive session, shared by its tools, its engine and its front end.
//!   `exec` and each agent have their own, only for the kept outputs (below): there
//!   `background: true` is refused.
//! - A turn's end and its interrupt do not touch a background command. It ends by itself, by
//!   [`Job::stop`] or with the session ([`Background::close`], [`Background::stop_everything`]).
//! - The end of a command reaches the model once, as a line with the next tool result or the next
//!   message of the user ([`crate::engine`]), unless the model has seen it already.
//! - An output of any command that was cut for the model stays here whole ([`Background::keep`]),
//!   under an id of the same row, to be read in parts.

mod kept;
mod model_text;
mod text;

pub use kept::PartAt;
pub(crate) use model_text::is_kept_marker;
pub use model_text::omitted_kept;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::protocol::Event;
use crate::session::JournalRecord;
use crate::slash::SHELL_CALL;

/// Background commands running at once.
pub const MAX_RUNNING: usize = 5;
/// Output kept per command; the oldest goes first.
pub const OUTPUT_BYTES: usize = 1024 * 1024;
/// Ended commands kept for `/ps` and for reading the rest of their output.
const MAX_ENDED: usize = 5;
/// The longest wait for the commands to end when the session does. A command that ignores the
/// request to stop is killed within it.
const CLOSE_WAIT: Duration = Duration::from_secs(4);
/// `/ps`: the end of the output that is looked at, and the lines shown of it.
const TAIL_BYTES: usize = 4096;
const TAIL_LINES: usize = 3;

/// `/ps ...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsCommand {
    List,
    Stop(u32),
    StopAll,
}

impl PsCommand {
    /// `None`: an unknown argument.
    pub(crate) fn parse(arg: &str) -> Option<Self> {
        let words: Vec<&str> = arg.split_whitespace().collect();
        match words[..] {
            [] => Some(Self::List),
            ["stop", "all"] => Some(Self::StopAll),
            ["stop", id] => id.parse().ok().map(Self::Stop),
            _ => None,
        }
    }
}

/// Who stopped a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoppedBy {
    /// It reads the end in the result of its call.
    Model,
    User,
    /// The session or the conversation ended: nobody is told.
    Program,
}

/// Whether the model knows that the command has ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Told {
    #[default]
    No,
    /// In a message the server has not taken yet.
    Sent,
    Yes,
}

/// How a command ended.
#[derive(Debug)]
struct End {
    /// For the model: `exit code: 0`.
    line: String,
    after: Duration,
}

/// The last [`OUTPUT_BYTES`] of the output (UTF-8) and what of it was not read yet.
#[derive(Debug, Default)]
struct Ring {
    bytes: VecDeque<u8>,
    /// Where the unread part begins in `bytes`.
    unread: usize,
    /// Unread bytes that had to go.
    dropped: usize,
}

impl Ring {
    fn push(&mut self, text: &str) {
        self.bytes.extend(text.as_bytes());
        let mut cut = self.bytes.len().saturating_sub(OUTPUT_BYTES);
        // Not into a character.
        while self.bytes.get(cut).is_some_and(|b| b & 0xC0 == 0x80) {
            cut += 1;
        }
        self.bytes.drain(..cut);
        self.dropped += cut.saturating_sub(self.unread);
        self.unread = self.unread.saturating_sub(cut);
    }

    fn has_unread(&self) -> bool {
        self.unread < self.bytes.len() || self.dropped > 0
    }

    fn since(&self, start: usize) -> String {
        let bytes: Vec<u8> = self.bytes.range(start..).copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn take(&mut self) -> (String, usize) {
        let text = self.since(self.unread);
        self.unread = self.bytes.len();
        (text, std::mem::take(&mut self.dropped))
    }
}

/// The output of a command since the last read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOutput {
    pub text: String,
    /// Bytes lost in front of `text`: more than [`OUTPUT_BYTES`] came since the last read.
    pub dropped: usize,
    /// How the command ended; `None`: it runs.
    pub end: Option<String>,
}

#[derive(Debug, Default)]
struct JobState {
    output: Ring,
    end: Option<End>,
    stopped: Option<StoppedBy>,
    told: Told,
}

#[derive(Debug)]
struct Inner {
    command: String,
    started: Instant,
    stop: CancellationToken,
    /// 0: not in the background.
    id: AtomicU32,
    state: Mutex<JobState>,
    changed: Notify,
}

/// One command: what the task that runs it and everybody else share.
#[derive(Debug, Clone)]
pub struct Job(Arc<Inner>);

impl Job {
    pub fn new(command: &str, started: Instant) -> Self {
        Self(Arc::new(Inner {
            command: command.to_owned(),
            started,
            stop: CancellationToken::new(),
            id: AtomicU32::new(0),
            state: Mutex::default(),
            changed: Notify::new(),
        }))
    }

    fn state(&self) -> MutexGuard<'_, JobState> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Cancelled when the command must stop.
    pub fn stop_token(&self) -> &CancellationToken {
        &self.0.stop
    }

    pub fn is_background(&self) -> bool {
        self.0.id.load(Ordering::Relaxed) != 0
    }

    pub fn push(&self, text: &str) {
        self.state().output.push(text);
        self.0.changed.notify_waiters();
    }

    /// Asks the command to stop; [`Self::ended`] tells when it has.
    pub fn stop(&self, by: StoppedBy) {
        let mut state = self.state();
        if state.end.is_none() {
            state.stopped = Some(by);
        }
        drop(state);
        self.0.stop.cancel();
    }

    /// The command has ended; `line` is for the model (`exit code: 0`). Returns what the user is
    /// told, if anything.
    pub fn finish(&self, line: &str) -> Option<String> {
        let mut state = self.state();
        let by_user = state.stopped == Some(StoppedBy::User);
        let line = if by_user {
            model_text::STOPPED_BY_USER
        } else {
            line
        };
        state.end = Some(End {
            line: line.to_owned(),
            after: self.0.started.elapsed(),
        });
        let quiet = matches!(state.stopped, Some(StoppedBy::Model | StoppedBy::Program));
        if quiet {
            state.told = Told::Yes;
        }
        drop(state);
        self.0.changed.notify_waiters();
        let id = self.0.id.load(Ordering::Relaxed);
        (!quiet).then(|| text::ended(id, (!by_user).then_some(line), &self.0.command))
    }

    /// For the model: what came since the last call. An end it reports is known to the model.
    pub fn take_output(&self) -> NewOutput {
        let mut state = self.state();
        let (text, dropped) = state.output.take();
        let end = state.end.as_ref().map(|end| end.line.clone());
        if end.is_some() {
            state.told = Told::Yes;
        }
        NewOutput { text, dropped, end }
    }

    /// Waits for output nobody has read or for the end. Cancel safe.
    pub async fn news(&self) {
        self.until(|state| state.end.is_some() || state.output.has_unread())
            .await;
    }

    /// Waits for the end. Cancel safe.
    pub async fn ended(&self) {
        self.until(|state| state.end.is_some()).await;
    }

    async fn until(&self, ready: fn(&JobState) -> bool) {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            // Before the look: a change right after it is not missed.
            changed.as_mut().enable();
            if ready(&self.state()) {
                return;
            }
            changed.await;
        }
    }

    fn runs(&self) -> bool {
        self.state().end.is_none()
    }

    /// The entry of `/ps`.
    fn describe(&self, id: u32) -> String {
        let state = self.state();
        let (end, time) = match &state.end {
            Some(end) => (Some(end.line.as_str()), end.after),
            None => (None, self.0.started.elapsed()),
        };
        let start = state.output.bytes.len().saturating_sub(TAIL_BYTES);
        let tail = state.output.since(start);
        let mut lines: Vec<&str> = tail
            .lines()
            // A progress bar writes over its line.
            .map(|line| line.rsplit('\r').next().unwrap_or(line))
            .filter(|line| !line.trim().is_empty())
            .collect();
        let skip = lines.len().saturating_sub(TAIL_LINES);
        lines.drain(..skip);
        text::row(id, end, time, &self.0.command, &lines)
    }
}

#[derive(Debug, Default)]
struct State {
    /// By id, oldest first.
    jobs: Vec<(u32, Job)>,
    kept: kept::Kept,
    /// Of `jobs` and `kept` together.
    last_id: u32,
    /// The command a turn is waiting for: cancelling this moves it to the background.
    current: Option<CancellationToken>,
    /// Stopped with their conversation and no longer listed; they may take a while to end.
    stopping: Vec<Job>,
    /// The session ends: nothing starts any more.
    closed: bool,
}

impl State {
    fn has_room(&self) -> bool {
        !self.closed && self.running() < MAX_RUNNING
    }

    fn running(&self) -> usize {
        self.jobs.iter().filter(|(_, job)| job.runs()).count()
    }

    /// Makes room for one more ended command: first those the model knows about.
    fn forget_ended(&mut self) {
        while self.jobs.len() - self.running() >= MAX_ENDED {
            let known = |(_, job): &(u32, Job)| job.state().told == Told::Yes;
            let ended = |(_, job): &(u32, Job)| !job.runs();
            let at = self.jobs.iter().position(known);
            let Some(at) = at.or_else(|| self.jobs.iter().position(ended)) else {
                return;
            };
            self.jobs.remove(at);
        }
    }
}

/// What Ctrl+B did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moved {
    /// No command is running that a turn waits for.
    Nothing,
    Asked,
    /// [`MAX_RUNNING`] commands run already.
    Full,
}

/// A call of a tool that can take a new id ([`Background::add`], [`Background::keep`]).
fn gives_ids(record: &JournalRecord) -> bool {
    let JournalRecord::Event { event, .. } = record else {
        return false;
    };
    matches!(event, Event::ToolCallStarted { name, .. } if matches!(
        name.as_str(),
        "run_command" | "command_output" | "command_stop" | SHELL_CALL
    ))
}

/// The background commands and the kept outputs of a session; clones share them.
#[derive(Debug, Clone, Default)]
pub struct Background(Arc<Mutex<State>>);

impl Background {
    /// For a session that goes on with the journal of `records`: an id the conversation has seen
    /// must not name another command now. The journal does not hold the ids, but every one came
    /// from a call in it, and a call gives two at most (its command goes to the background, and
    /// the output so far is cut).
    pub fn resuming(records: &[JournalRecord]) -> Self {
        let background = Self::default();
        let calls = records.iter().filter(|record| gives_ids(record)).count();
        background.state().last_id = u32::try_from(calls * 2).unwrap_or(0);
        background
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Room for one more running command.
    pub fn has_room(&self) -> bool {
        self.state().has_room()
    }

    /// Takes the command in; its id, or `None` without room.
    pub fn add(&self, job: &Job) -> Option<u32> {
        // One lock with the look: a command added after a `close` would outlive it.
        let mut state = self.state();
        if !state.has_room() {
            return None;
        }
        state.forget_ended();
        state.last_id += 1;
        let id = state.last_id;
        job.0.id.store(id, Ordering::Relaxed);
        state.jobs.push((id, job.clone()));
        Some(id)
    }

    pub fn get(&self, id: u32) -> Option<Job> {
        let state = self.state();
        let found = state.jobs.iter().find(|(n, _)| *n == id);
        found.map(|(_, job)| job.clone())
    }

    /// Keeps `text`, an output of `job` too long for one result, for [`Self::kept_part`]; its id.
    pub fn keep(&self, job: &Job, text: String) -> u32 {
        let mut state = self.state();
        state.last_id += 1;
        let id = state.last_id;
        state.kept.add(id, &job.0.command, text);
        id
    }

    /// The next part of a kept output for the model: at most `max_chars` characters after a line
    /// about the part. After the last part it starts over. `None`: no such output (any more).
    pub fn kept_part(&self, id: u32, max_chars: usize) -> Option<String> {
        self.kept_part_at(id, PartAt::default(), max_chars)
    }

    /// [`Self::kept_part`] that begins where `at` says.
    pub fn kept_part_at(&self, id: u32, at: PartAt<'_>, max_chars: usize) -> Option<String> {
        self.state().kept.part(id, at, max_chars)
    }

    /// A turn waits for a command as long as the returned value lives.
    pub fn foreground(&self) -> Foreground {
        let asked = CancellationToken::new();
        self.state().current = Some(asked.clone());
        Foreground {
            background: self.clone(),
            asked,
        }
    }

    /// A turn waits for a command that can be moved.
    pub fn can_move(&self) -> bool {
        let state = self.state();
        state.current.as_ref().is_some_and(|c| !c.is_cancelled())
    }

    /// Ctrl+B: the command the turn waits for goes to the background.
    pub fn move_current(&self) -> Moved {
        if !self.can_move() {
            return Moved::Nothing;
        }
        if !self.has_room() {
            return Moved::Full;
        }
        if let Some(current) = &self.state().current {
            current.cancel();
        }
        Moved::Asked
    }

    /// Carries out `/ps` (`None`: an unknown argument) and returns what to print.
    pub fn command(&self, command: Option<PsCommand>) -> String {
        match command {
            Some(PsCommand::List) => self.list(),
            Some(PsCommand::Stop(id)) => self.stop_by_user(Some(id)),
            Some(PsCommand::StopAll) => self.stop_by_user(None),
            None => text::PS_USAGE.to_owned(),
        }
    }

    fn list(&self) -> String {
        let state = self.state();
        if state.jobs.is_empty() {
            return text::NONE.to_owned();
        }
        let rows = state.jobs.iter().map(|(id, job)| job.describe(*id));
        text::list(&rows.collect::<Vec<_>>())
    }

    /// `None`: all of them.
    fn stop_by_user(&self, id: Option<u32>) -> String {
        let state = self.state();
        let wanted = |n: u32| id.is_none_or(|id| id == n);
        let mut stopping = Vec::new();
        for (n, job) in state
            .jobs
            .iter()
            .filter(|(n, job)| wanted(*n) && job.runs())
        {
            job.stop(StoppedBy::User);
            stopping.push(*n);
        }
        text::stopping(id, &stopping)
    }

    /// The status line part; `None`: nothing runs.
    pub fn status(&self) -> Option<String> {
        let running = self.state().running();
        (running > 0).then(|| text::status(running))
    }

    /// What `/new` and `/resume` say about the commands they stop; `None`: nothing runs.
    pub fn stop_notice(&self) -> Option<String> {
        let running = self.state().running();
        (running > 0).then(|| text::stopped_with_session(running))
    }

    /// Stops all commands and forgets them and the kept outputs, without waiting (`/new`).
    pub fn stop_everything(&self) {
        self.stop_all(false);
    }

    /// The session ends: stops all commands and waits until their processes are gone, also those of
    /// an earlier [`Self::stop_everything`] or `close`, at most [`CLOSE_WAIT`]. Nothing starts
    /// afterwards.
    pub async fn close(&self) {
        let jobs = self.stop_all(true);
        let gone = async {
            for job in &jobs {
                job.ended().await;
            }
        };
        let _ = tokio::time::timeout(CLOSE_WAIT, gone).await;
    }

    fn stop_all(&self, close: bool) -> Vec<Job> {
        let mut state = self.state();
        state.closed |= close;
        state.kept = kept::Kept::default();
        let jobs = std::mem::take(&mut state.jobs);
        state.stopping.extend(jobs.into_iter().map(|(_, job)| job));
        state.stopping.retain(Job::runs);
        let stopping = state.stopping.clone();
        drop(state);
        for job in &stopping {
            job.stop(StoppedBy::Program);
        }
        stopping
    }

    /// Lines about the commands that ended and that the model does not know about; `now` is what
    /// it knows after this.
    fn notes(&self, now: Told) -> Option<String> {
        let mut lines = Vec::new();
        for (id, job) in &self.state().jobs {
            let mut state = job.state();
            if state.told == Told::Yes {
                continue;
            }
            if let Some(end) = &state.end {
                lines.push(model_text::ended(*id, &end.line, &job.0.command));
                state.told = now;
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// For a tool result, which is kept until the server has it.
    pub(crate) fn notes_for_result(&self) -> Option<String> {
        self.notes(Told::Yes)
    }

    /// For a message of the user, which may fail to arrive: said again until
    /// [`Self::message_arrived`].
    pub(crate) fn notes_for_message(&self) -> Option<String> {
        self.notes(Told::Sent)
    }

    pub(crate) fn message_arrived(&self) {
        for (_, job) in &self.state().jobs {
            let mut state = job.state();
            if state.told == Told::Sent {
                state.told = Told::Yes;
            }
        }
    }

    /// The running commands, for a model that may have forgotten them (after a compaction).
    pub(crate) fn running_note(&self) -> Option<String> {
        let state = self.state();
        let running = state.jobs.iter().filter(|(_, job)| job.runs());
        let list: Vec<String> = running
            .map(|(id, job)| model_text::entry(*id, &job.0.command))
            .collect();
        (!list.is_empty()).then(|| model_text::running(&list))
    }
}

/// See [`Background::foreground`].
#[derive(Debug)]
pub struct Foreground {
    background: Background,
    asked: CancellationToken,
}

impl Foreground {
    /// Waits until the user moves the command to the background. Cancel safe.
    pub async fn asked(&self) {
        self.asked.cancelled().await;
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        self.background.state().current = None;
    }
}

#[cfg(test)]
mod tests;
