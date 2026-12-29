//! One session of the client: an engine, its turn and the question that waits for an answer.

mod slash;
#[cfg(test)]
mod tests;
mod upload;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use naparnik_api::ErrorKind;
use naparnik_core::config::{KeyLookupError, PermissionMode};
use naparnik_core::display::sanitize;
use naparnik_core::permissions::{Confirmations, PathVerdict};
use naparnik_core::protocol::{Decision, Event, Op};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::ask::Asked;
use super::rpc::{AUTH_REQUIRED, Failure, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, Peer};
use super::view::{self, View};
use super::{CLOSE_WAIT, Load, prompt, sessions, text};
use crate::context::Context;
use crate::errors;
use crate::mcp::StartingServers;
use crate::retention::Retention;
use crate::session::{self, Mcp, Session, Setup, Source};

/// Part of CLOSE_WAIT for the engine to report which calls ran.
const CLOSING_EVENTS_WAIT: Duration = Duration::from_secs(1);

/// The session of the terminal dialogue with nothing on the command line.
const SETUP: Setup = Setup {
    mode: None,
    max_rounds: None,
    non_interactive: false,
    persist_rules: true,
    ignore_budget: false,
    prefetch_budget: false,
    yolo: false,
};

/// What the client wants of a session.
pub(super) enum Command {
    Prompt {
        id: Value,
        blocks: Vec<prompt::Block>,
    },
    Cancel,
    SetMode {
        id: Value,
        mode: PermissionMode,
    },
}

type Commands = UnboundedReceiver<Command>;

/// A `session/new` or `session/load` to carry out.
pub(super) struct Opening {
    pub(super) peer: Rc<Peer>,
    pub(super) load: Load,
    pub(super) cwd: PathBuf,
    /// The id of the saved session to go on with.
    pub(super) past: Option<String>,
    /// The request to answer.
    pub(super) request: Value,
    /// Gets the id of the session before the client does.
    pub(super) name: Rc<RefCell<String>>,
    pub(super) commands: UnboundedReceiver<Command>,
    /// Told when the session has ended.
    pub(super) end: oneshot::Sender<()>,
    pub(super) stopping: tokio::sync::watch::Receiver<()>,
}

/// The session and the updates that show what was said in it before.
type Started = (Context, Session, Vec<Value>);

/// [`start`] on its thread; `None`: it was told to stop.
type Starting = JoinHandle<Option<Result<Started, Failure>>>;

/// Starts the session and serves it until its commands end (the client closed it or is gone) or
/// its engine does.
pub(super) async fn run(mut opening: Opening) {
    let (stay, gone) = oneshot::channel();
    let servers = StartingServers::default();
    let mut starting = start_aside(&opening, gone, servers.clone());
    let started = tokio::select! {
        // A close already received takes priority even if the start is ready too.
        biased;
        _ = opening.commands.recv() => {
            drop(stay);
            if opening.past.is_some() {
                let failure = Failure::new(INVALID_REQUEST, text::LOAD_CANCELLED);
                opening.peer.fail(&opening.request, &failure);
            }
            let wait = tokio::time::timeout(CLOSE_WAIT, opening.stopping.changed());
            return abandon(starting, servers, wait).await;
        }
        started = &mut starting => started,
    };
    let started = match started {
        Ok(Some(started)) => started,
        Ok(None) => return,
        Err(e) => Err(Failure::new(INTERNAL_ERROR, e.to_string())),
    };
    let (ctx, session, history) = match started {
        Ok(started) => started,
        Err(failure) => return opening.peer.fail(&opening.request, &failure),
    };
    *opening.name.borrow_mut() = session.session_id.clone();
    let mut live = Live::new(opening.peer, ctx, session);
    for update in &history {
        live.update(update);
    }
    if live.session.resumed_plan {
        live.update(&view::message(&format!("\n\n> {}", text::RESUMED_PLAN)));
    }
    let mut result = json!({"modes": live.modes()});
    if opening.past.is_none() {
        result["sessionId"] = json!(live.id);
    }
    live.peer.respond(&opening.request, &result);
    live.tell_commands();
    live.serve(&mut opening.commands).await;
    live.finish(std::io::stderr()).await;
    let _ = opening.end.send(());
}

/// [`start`] on a thread of its own: most of it waits for files and programs without giving way,
/// and the other sessions go on meanwhile. The engine and the MCP servers it starts run on this
/// runtime. It stops at its next `await` when the sender of `gone` is dropped.
fn start_aside(
    opening: &Opening,
    gone: oneshot::Receiver<()>,
    servers: StartingServers,
) -> Starting {
    let load = Arc::clone(&opening.load);
    let cwd = opening.cwd.clone();
    let past = opening.past.clone();
    let runtime = Handle::current();
    tokio::task::spawn_blocking(move || {
        runtime.block_on(async {
            tokio::select! {
                biased;
                _ = gone => None,
                started = start(&load, &cwd, past.as_deref(), servers) => Some(started),
            }
        })
    })
}

/// Waits up to `wait` for a start nobody needs any more, and ends the session if it was ready by
/// then. Otherwise it stops the MCP servers of the start, also of one that is stuck where it
/// cannot be stopped.
pub(super) async fn abandon(starting: Starting, servers: StartingServers, wait: impl Future) {
    let ended = tokio::select! {
        biased;
        result = starting => result.ok().flatten(),
        _ = wait => None,
    };
    if let Some(Ok((_ctx, mut session, _))) = ended {
        session.close().await;
    } else {
        servers.give_up().await;
    }
}

pub(super) async fn start(
    load: &Load,
    cwd: &Path,
    past: Option<&str>,
    servers: StartingServers,
) -> Result<Started, Failure> {
    let ctx = load(cwd).map_err(|e| not_started(&e))?;
    let (source, history) = match past {
        None => (Source::New { journal: true }, Vec::new()),
        Some(id) => {
            // Check for shutdown after disk I/O, before starting any servers.
            let locked = sessions::find(&ctx, id)?;
            tokio::task::yield_now().await;
            let history = sessions::replay(&locked.journal, &ctx.cwd, sessions::MAX_HISTORY);
            (Source::Resume(Box::new(locked)), history)
        }
    };
    let session = session::start(&ctx, SETUP, source, Mcp::StartInto(servers)).await;
    let session = session.map_err(|e| not_started(&e))?;
    Ok((ctx, session, history))
}

pub(super) fn not_started(error: &anyhow::Error) -> Failure {
    let code = if error.is::<KeyLookupError>() {
        AUTH_REQUIRED
    } else {
        INTERNAL_ERROR
    };
    Failure::new(code, errors::render(error))
}

/// A `session/prompt` being carried out.
struct Turn {
    request: Value,
    cancelled: bool,
    /// `/compact`: no turn of the engine, it ends with the answer to the op.
    compacting: bool,
}

enum Pending {
    Op(Op),
    Files(naparnik_core::engine::AttachmentDraft),
}

struct Live {
    peer: Rc<Peer>,
    id: String,
    session: Session,
    retention: Retention,
    ctx: Context,
    known: slash::Known,
    /// The commands the client was last told of.
    told: Option<Value>,
    view: View,
    /// Calls shown as running for which the client still needs a final status.
    open_calls: BTreeSet<String>,
    turn: Option<Turn>,
    /// The op of the turn while the engine is starting, so that a cancel can take it back.
    held: Option<Pending>,
    progress: crate::attachments::Progress,
    /// The question of the engine; its next events wait for the answer, as in the terminal.
    asked: Option<(Asked, oneshot::Receiver<Value>)>,
    /// What to tell the user in the next turn.
    notes: Vec<String>,
}

/// The client's answer; `None`: there will be none.
async fn answer(asked: &mut Option<(Asked, oneshot::Receiver<Value>)>) -> Option<Value> {
    match asked {
        Some((_, answer)) => answer.await.ok(),
        None => None,
    }
}

impl Live {
    fn new(peer: Rc<Peer>, ctx: Context, session: Session) -> Self {
        let config = &ctx.config;
        let undecided = !config.project_trusted && !config.project_declined;
        let notes = undecided.then(|| text::NOT_TRUSTED.to_owned());
        Self {
            peer,
            id: session.session_id.clone(),
            retention: session::start_retention(&ctx, &session),
            session,
            view: View::new(ctx.cwd.clone()),
            open_calls: BTreeSet::new(),
            ctx,
            known: slash::Known::default(),
            told: None,
            turn: None,
            held: None,
            progress: Default::default(),
            asked: None,
            notes: notes.into_iter().collect(),
        }
    }

    /// Keep `full-auto` available when the user's settings would start a new session in
    /// it, even if this session resumed in `plan`.
    fn offered(&self) -> Vec<PermissionMode> {
        let started = [self.session.mode, self.ctx.config.settings.mode];
        let full_auto = self.session.confirmations == Confirmations::SkipAll
            || started.contains(&PermissionMode::FullAuto);
        let mut modes = PermissionMode::ALL.to_vec();
        modes.retain(|mode| *mode != PermissionMode::FullAuto || full_auto);
        modes
    }

    fn modes(&self) -> Value {
        let mode =
            |mode: &PermissionMode| json!({"id": mode.as_str(), "name": text::mode_name(*mode)});
        let modes: Vec<Value> = self.offered().iter().map(mode).collect();
        json!({"currentModeId": self.session.mode.as_str(), "availableModes": modes})
    }

    async fn serve(&mut self, commands: &mut Commands) {
        loop {
            tokio::select! {
                biased;
                command = commands.recv() => match command {
                    Some(command) => self.command(command, commands).await,
                    None => return,
                },
                answer = answer(&mut self.asked), if self.asked.is_some() => {
                    self.answered(answer.as_ref());
                }
                event = self.session.handle.events.recv(), if self.asked.is_none() => match event {
                    Some(event) => self.event(event),
                    None => return self.failed(ErrorKind::Other, crate::text::ENGINE_GONE),
                },
            }
        }
    }

    /// What `work` of a command gives, while the client is listened to; `None`: it cancelled the
    /// command or closed the session.
    async fn beside<T>(&self, commands: &mut Commands, work: impl Future<Output = T>) -> Option<T> {
        let mut work = std::pin::pin!(work);
        loop {
            tokio::select! {
                biased;
                command = commands.recv() => match command {
                    None | Some(Command::Cancel) => return None,
                    Some(Command::Prompt { id, .. }) => self.busy(&id),
                    Some(Command::SetMode { id, mode }) => self.set_mode(&id, mode),
                },
                done = &mut work => return Some(done),
            }
        }
    }

    fn busy(&self, id: &Value) {
        let busy = Failure::new(INVALID_REQUEST, text::BUSY);
        self.peer.fail(id, &busy);
    }

    /// Gives the engine the work of the turn, once it has started.
    fn start_turn(&mut self, op: Op) {
        self.submit(Pending::Op(op));
    }

    fn submit(&mut self, pending: Pending) {
        if !self.known.started {
            self.held = Some(pending);
            return;
        }
        match pending {
            Pending::Op(op) => self.op(op),
            Pending::Files(draft) => {
                if self.session.handle.submit_attachments(draft).is_err() {
                    self.finish_command(naparnik_core::slash::files::text::BUSY);
                }
            }
        }
    }

    /// The engine that is gone also ends its events; that is reported there.
    fn op(&self, op: Op) {
        let _ = self.session.handle.ops.send(op);
    }

    fn track_call(&mut self, update: &Value) {
        let Some(id) = update["toolCallId"].as_str() else {
            return;
        };
        match update["status"].as_str() {
            Some("in_progress") if update["sessionUpdate"] == "tool_call" => {
                self.open_calls.insert(id.to_owned());
            }
            Some("completed" | "failed") => {
                self.open_calls.remove(id);
            }
            _ => {}
        }
    }

    fn update(&mut self, update: &Value) {
        self.track_call(update);
        let params = json!({"sessionId": self.id, "update": update});
        self.peer.notify("session/update", &params);
    }

    async fn command(&mut self, command: Command, commands: &mut Commands) {
        match command {
            Command::Prompt { id, .. } if self.turn.is_some() => self.busy(&id),
            Command::Prompt { id, blocks } => {
                self.turn = Some(Turn {
                    request: id,
                    cancelled: false,
                    compacting: false,
                });
                for note in std::mem::take(&mut self.notes) {
                    self.note(note);
                }
                self.input(blocks, commands).await;
            }
            Command::Cancel => self.cancel(),
            Command::SetMode { id, mode } => self.set_mode(&id, mode),
        }
    }

    fn cancel(&mut self) {
        let Some(turn) = &mut self.turn else {
            return;
        };
        turn.cancelled = true;
        self.asked = None;
        self.op(Op::Interrupt);
        if self.held.take().is_some() {
            self.end("cancelled");
        }
    }

    fn cancelled(&self) -> bool {
        self.turn.as_ref().is_some_and(|turn| turn.cancelled)
    }

    /// The message for the model. A secret file the editor attached is closed here as it is to
    /// `read_file`, and the user is told.
    fn message(&mut self, blocks: Vec<prompt::Block>) -> String {
        let guard = self.session.handle.policy.borrow().guard().clone();
        let cwd = &self.ctx.cwd;
        let secret = |path: &Path| guard.check(path, cwd, false) == PathVerdict::Secret;
        let (text, refused) = prompt::message(blocks, secret);
        for name in refused {
            self.note(text::file_closed(&name));
        }
        text
    }

    fn set_mode(&self, id: &Value, mode: PermissionMode) {
        let offered = self.offered();
        if offered.contains(&mode) {
            self.op(Op::SetMode { mode });
            self.peer.respond(id, &json!({}));
        } else {
            let failure = Failure::new(INVALID_PARAMS, text::bad_mode(&offered));
            self.peer.fail(id, &failure);
        }
    }

    fn event(&mut self, event: Event) {
        // Before the match: the view also follows the events answered here.
        let update = self.view.update(&event);
        self.known.observe(&event);
        let compacted = self.compacting() && event.ends_compact();
        if matches!(event, Event::TurnInterrupted | Event::Error { .. }) {
            // A new prompt always supplies its own files, never a retry of a previous one.
            drop(self.session.handle.take_attachment_draft());
        }
        match event {
            Event::SessionStarted { .. } => {
                if let Some(op) = self.held.take() {
                    self.submit(op);
                }
            }
            Event::AttachmentProgress { .. } => {
                if let Some(line) = self.progress.update(&event) {
                    self.note(line);
                }
            }
            // The cancel came while the hooks of the start ran: it stopped only them.
            Event::TurnStarted if self.cancelled() => self.op(Op::Interrupt),
            Event::Compacted { .. } if compacted => self.finish_command(crate::text::COMPACTED),
            Event::ApprovalRequested { .. } | Event::Question { .. } => self.ask(&event),
            Event::TurnCompleted {
                stopped_by_user, ..
            } => self.end(if stopped_by_user {
                "max_turn_requests"
            } else {
                "end_turn"
            }),
            // Without a cancel of the client: the user left the plan or stopped at the limits.
            Event::TurnInterrupted => self.end("end_turn"),
            Event::Error { kind, message } => self.failed(kind, &message),
            Event::Warning { message } | Event::ResumeFailed { message, .. } => {
                self.note(format!("{}: {message}", crate::text::WARNING));
                if compacted {
                    self.end("end_turn");
                }
            }
            Event::Notice { message } => self.note(message),
            _ => {
                if let Some(update) = update {
                    self.update(&update);
                }
            }
        }
    }

    /// Tells the user something as a quoted part of the answer; between turns it waits for the
    /// next one, since a client may drop what comes then.
    fn note(&mut self, note: String) {
        if self.turn.is_none() {
            self.notes.push(note);
            return;
        }
        let quoted = sanitize(&note).replace('\n', "\n> ");
        self.update(&view::message(&format!("\n\n> {quoted}\n\n")));
    }

    fn ask(&mut self, event: &Event) {
        let Some(asked) = Asked::of(event, &self.view) else {
            return;
        };
        // Cancelled meanwhile. An engine that is stopping already ignores the refusal.
        if self.cancelled() {
            let (refusal, _) = asked.answer(None);
            return self.op(refusal);
        }
        let mut params = asked.params().clone();
        params["sessionId"] = json!(self.id);
        let answer = self.peer.request("session/request_permission", &params);
        self.asked = Some((asked, answer));
    }

    fn answered(&mut self, answer: Option<&Value>) {
        let Some((asked, _)) = self.asked.take() else {
            return;
        };
        let (op, update) = asked.answer(answer);
        if let Some(update) = update {
            self.update(&update);
        }
        if let Op::Approval {
            decision: Decision::ApprovePlan { mode },
            ..
        } = &op
        {
            let mode = mode.as_str();
            self.update(&json!({"sessionUpdate": "current_mode_update", "currentModeId": mode}));
        }
        self.op(op);
    }

    /// Answers the prompt; a cancelled one always as cancelled.
    fn end(&mut self, reason: &str) {
        self.close_calls();
        if let Some(turn) = self.turn.take() {
            let reason = if turn.cancelled { "cancelled" } else { reason };
            let result = json!({"stopReason": reason});
            self.peer.respond(&turn.request, &result);
        }
    }

    fn close_calls(&mut self) {
        // Each final update also removes the id from open_calls.
        for update in self.view.close_accepted() {
            self.unknown_result(update);
        }
        while let Some(id) = self.open_calls.pop_first() {
            self.unknown_result(view::call_status(&id, "failed"));
        }
    }

    fn unknown_result(&mut self, mut update: Value) {
        update["content"] = json!([view::block(text::CALL_UNKNOWN)]);
        self.update(&update);
    }

    fn failed(&mut self, kind: ErrorKind, message: &str) {
        self.close_calls();
        let message = errors::describe_with_hint(kind, message, Some(&self.ctx.network_hint()));
        let message = sanitize(&message).into_owned();
        match self.turn.take_if(|turn| !turn.cancelled) {
            Some(turn) => {
                let code = if kind == ErrorKind::Unauthorized {
                    AUTH_REQUIRED
                } else {
                    INTERNAL_ERROR
                };
                self.peer.fail(&turn.request, &Failure::new(code, message));
            }
            None if self.turn.is_some() => self.end("cancelled"),
            None => self.note(message),
        }
    }

    /// A call can be visible before it runs. The engine reports calls it never ran before
    /// sending the closing request, so stop reading as soon as every call has its result.
    async fn drain_calls(&mut self) {
        while self.turn.is_some() && !self.open_calls.is_empty() {
            let Some(event) = self.session.handle.events.recv().await else {
                break;
            };
            self.event(event);
        }
    }

    /// Stops the turn, then what the session left running. A question without an answer is
    /// never a "yes": the engine stops at it.
    async fn finish(mut self, mut log: impl std::io::Write) {
        self.cancel();
        let _ = tokio::time::timeout(CLOSING_EVENTS_WAIT, self.drain_calls()).await;
        self.end("cancelled");
        for note in self.notes {
            let _ = writeln!(log, "{}", sanitize(&note));
        }
        self.session.close().await;
        self.retention.finish().await;
    }
}
