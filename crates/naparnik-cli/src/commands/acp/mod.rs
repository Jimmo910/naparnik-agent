//! `naparnik acp`: a server of the Agent Client Protocol (version 1) over stdin and stdout, for
//! editors such as Zed. What is supported: docs/ACP.md.
//!
//! The same engine, rules, trust and sandbox as in the terminal. stdout carries only messages of
//! the protocol; everything else goes to stderr. All sessions run on the thread of [`serve`]
//! (a [`LocalSet`]), each as a task of its own ([`live`]); only their start has another thread.

mod ask;
mod files;
mod live;
mod model_text;
mod prompt;
mod rpc;
mod sessions;
mod text;
mod view;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::io::{IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::config::PermissionMode;
use serde_json::{Value, json};
use tokio::sync::mpsc::{Receiver, UnboundedSender, channel, unbounded_channel};
use tokio::sync::{oneshot, watch};
use tokio::task::{JoinSet, LocalSet};

use crate::cli::Cli;
use crate::context::Context;
use crate::errors::EXIT_OK;
use crate::signals::{self, Interrupts};
use live::{Command, Opening};
use rpc::{Failure, Line, Peer};

/// How long the end of the program waits for the client to take what is queued for it.
const FLUSH_WAIT: Duration = Duration::from_secs(10);

/// Time allowed for `session/close` and for pending replies after EOF.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// The settings and the key for a working directory.
type Load = Arc<dyn Fn(&Path) -> anyhow::Result<Context> + Send + Sync>;

pub(super) async fn run(cli: Cli) -> anyhow::Result<u8> {
    let mut interrupts = Interrupts::new()?;
    if std::io::stdin().is_terminal() {
        log(text::TERMINAL_HINT);
    }
    let (tx, lines) = channel(rpc::INPUT_QUEUE);
    std::thread::spawn(move || rpc::read_lines(std::io::stdin().lock(), rpc::MAX_LINE, &tx));
    // The client cannot give trust: the project keeps the answer given in the terminal.
    let load = Arc::new(move |cwd: &Path| Context::load_for(&cli, Some(cwd), false));
    let data = crate::history::data_dir()?;
    let stop = async {
        tokio::select! {
            () = interrupts.next() => {}
            _ = signals::terminated() => {}
        }
    };
    let out = Box::new(std::io::stdout());
    serve(lines, out, rpc::STALL, load, data, stop).await;
    Ok(EXIT_OK)
}

/// A line on stderr, which editors keep as the log; it may be closed.
fn log(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Serves the client until its lines end, it stops taking messages (`stall`: see [`rpc::writer`])
/// or `stop`, then ends every session. `data`: the data directory with the saved sessions.
async fn serve(
    lines: Receiver<Line>,
    out: Box<dyn Write + Send>,
    stall: Duration,
    load: Load,
    data: PathBuf,
    stop: impl Future<Output = ()>,
) {
    let (out, writing) = rpc::writer(out, stall);
    let mut server = Server::new(Peer::new(out), load, data);
    let local = LocalSet::new();
    let served = local.run_until(async move {
        let mut writing = tokio::task::spawn_local(writing);
        let lost = tokio::select! {
            biased;
            () = stop => false,
            // With the server's sender alive it ends only for a client that is gone.
            _ = &mut writing => true,
            () = server.read_input(lines) => false,
        };
        // Also drops the sender, so what is queued gets written and `writing` ends.
        server.close().await;
        if lost || tokio::time::timeout(FLUSH_WAIT, writing).await.is_err() {
            log(text::OUTPUT_LOST);
        }
    });
    served.await;
}

async fn join_tasks(tasks: &mut JoinSet<()>) {
    while tasks.join_next().await.is_some() {}
}

/// A session as the server sees it; dropping it ends the session.
struct Slot {
    /// The id; empty until the session has started.
    name: Rc<RefCell<String>>,
    /// Only a close may address a load by its requested id before it starts.
    loading: Option<String>,
    commands: UnboundedSender<Command>,
    /// Answers when the session has ended.
    ended: oneshot::Receiver<()>,
}

struct Server {
    peer: Rc<Peer>,
    load: Load,
    data: PathBuf,
    initialized: bool,
    sessions: Vec<Slot>,
    tasks: JoinSet<()>,
    /// Dropped on shutdown, including for loads already removed by `session/close`.
    stopping: watch::Sender<()>,
}

impl Server {
    fn new(peer: Peer, load: Load, data: PathBuf) -> Self {
        Self {
            peer: Rc::new(peer),
            load,
            data,
            initialized: false,
            sessions: Vec::new(),
            tasks: JoinSet::new(),
            stopping: watch::channel(()).0,
        }
    }

    async fn read_input(&mut self, mut lines: Receiver<Line>) {
        while let Some(line) = lines.recv().await {
            self.line(line);
        }
        // A client can close stdin and still read the answer to `session/list`.
        self.sessions.clear();
        let _ = tokio::time::timeout(CLOSE_WAIT, join_tasks(&mut self.tasks)).await;
    }

    async fn close(mut self) {
        drop(self.stopping);
        self.sessions.clear();
        join_tasks(&mut self.tasks).await;
    }

    fn line(&mut self, line: Line) {
        while self.tasks.try_join_next().is_some() {}
        let Line::Text(line) = line else {
            return self.refuse(rpc::INVALID_REQUEST, text::TOO_LONG);
        };
        if line.trim_ascii().is_empty() {
            return;
        }
        match serde_json::from_slice(&line) {
            Ok(message) => self.message(&message),
            Err(_) => self.refuse(rpc::PARSE_ERROR, text::NOT_JSON),
        }
    }

    /// An error for a message without a usable id.
    fn refuse(&self, code: i64, message: &str) {
        self.peer.fail(&Value::Null, &Failure::new(code, message));
    }

    fn message(&mut self, message: &Value) {
        let id = message.get("id");
        let good_id = id.is_none_or(|id| id.is_string() || id.is_number() || id.is_null());
        if message["jsonrpc"] != "2.0" || !good_id {
            return self.refuse(rpc::INVALID_REQUEST, text::NOT_A_MESSAGE);
        }
        let params = &message["params"];
        match (message["method"].as_str(), id) {
            (Some(method), Some(id)) => {
                if let Err(failure) = self.request(id, method, params) {
                    self.peer.fail(id, &failure);
                }
            }
            (Some("session/cancel"), None) => {
                // A notification has no answer, not even that the session is unknown.
                let _ = self.command(params, Command::Cancel);
            }
            (Some(_), None) => {}
            (None, Some(_)) if message.get("result").or(message.get("error")).is_some() => {
                self.peer.answered(message);
            }
            (None, _) => self.refuse(rpc::INVALID_REQUEST, text::NOT_A_MESSAGE),
        }
    }

    /// Carries out a request or hands it to its session, which answers it.
    fn request(&mut self, id: &Value, method: &str, params: &Value) -> Result<(), Failure> {
        if method == "initialize" {
            return self.initialize(id, params);
        }
        if !self.initialized {
            return Err(Failure::new(rpc::INVALID_REQUEST, text::NOT_INITIALIZED));
        }
        let id = id.clone();
        match method {
            "session/new" => self.open(id, params, None),
            "session/load" => {
                let past = params["sessionId"]
                    .as_str()
                    .ok_or_else(|| Failure::new(rpc::INVALID_PARAMS, text::NO_PAST_SESSION))?;
                self.open(id, params, Some(past.to_owned()))
            }
            "session/list" => self.list_sessions(id, params, sessions::list),
            "session/prompt" => {
                let blocks = prompt::blocks(&params["prompt"])?;
                self.command(params, Command::Prompt { id, blocks })
            }
            "session/set_mode" => {
                let mode = params["modeId"].as_str().and_then(PermissionMode::parse);
                let mode = mode.ok_or_else(|| {
                    Failure::new(rpc::INVALID_PARAMS, text::bad_mode(&PermissionMode::ALL))
                })?;
                self.command(params, Command::SetMode { id, mode })
            }
            "session/close" => {
                self.close_session(id, params);
                Ok(())
            }
            "authenticate" => Err(Failure::new(rpc::INVALID_PARAMS, text::NO_AUTH_METHODS)),
            _ => {
                let message = format!("{} {method}", text::UNKNOWN_METHOD);
                Err(Failure::new(rpc::METHOD_NOT_FOUND, message))
            }
        }
    }

    /// Whatever version the client asks for, we speak version 1; it leaves if it does not.
    fn initialize(&mut self, id: &Value, params: &Value) -> Result<(), Failure> {
        if !params["protocolVersion"].is_u64() {
            return Err(Failure::new(rpc::INVALID_PARAMS, text::BAD_VERSION));
        }
        self.initialized = true;
        let result = json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": {"image": true, "audio": false, "embeddedContext": true},
                "mcpCapabilities": {"http": false, "sse": false},
                "sessionCapabilities": {"close": {}, "list": {}},
            },
            "agentInfo": {
                "name": "naparnik", "title": "Naparnik", "version": crate::version::version(),
            },
            "authMethods": [],
        });
        self.peer.respond(id, &result);
        Ok(())
    }

    /// Ends the session and answers when its lock is free: the client may load it again at once.
    fn close_session(&mut self, request: Value, params: &Value) {
        let active = self.sessions.iter().position(|slot| slot.is(params));
        let at = active.or_else(|| {
            let id = params["sessionId"].as_str()?;
            self.sessions.iter().position(|slot| {
                slot.loading.as_deref() == Some(id)
                    && slot.name.borrow().is_empty()
                    && !slot.commands.is_closed()
            })
        });
        let ended = at.map(|at| self.sessions.remove(at).ended);
        let peer = Rc::clone(&self.peer);
        self.tasks.spawn_local(async move {
            if let Some(ended) = ended {
                let _ = tokio::time::timeout(CLOSE_WAIT, ended).await;
            }
            peer.respond(&request, &json!({}));
        });
    }

    /// The saved sessions, of one directory if `params` name it, read off this thread. Without
    /// [`Load`]: it would take the lock of a copy (`--worktree`) a session may be working in.
    fn list_sessions(
        &mut self,
        request: Value,
        params: &Value,
        list: impl FnOnce(&Path, Option<&Path>) -> Value + Send + 'static,
    ) -> Result<(), Failure> {
        let named = !params["cwd"].is_null();
        let cwd = named.then(|| working_dir(params)).transpose()?;
        if !params["cursor"].is_null() {
            return Err(Failure::new(rpc::INVALID_PARAMS, text::BAD_CURSOR));
        }
        let data = self.data.clone();
        let peer = Rc::clone(&self.peer);
        let mut stopping = self.stopping.subscribe();
        self.tasks.spawn_local(async move {
            let listed = tokio::select! {
                biased;
                result = tokio::task::spawn_blocking(move || list(&data, cwd.as_deref())) => result,
                _ = stopping.changed() => return,
            };
            match listed {
                Ok(listed) => peer.respond(&request, &listed),
                Err(e) => peer.fail(&request, &Failure::new(rpc::INTERNAL_ERROR, e.to_string())),
            }
        });
        Ok(())
    }

    /// A new session, or the saved one with the id `past`.
    fn open(
        &mut self,
        request: Value,
        params: &Value,
        past: Option<String>,
    ) -> Result<(), Failure> {
        let cwd = working_dir(params)?;
        let servers = params["mcpServers"].as_array().map_or(0, Vec::len);
        if servers > 0 {
            log(&text::servers_ignored(servers));
        }
        let (tx, commands) = unbounded_channel();
        let (end, ended) = oneshot::channel();
        let name = Rc::new(RefCell::new(String::new()));
        self.sessions.retain(|slot| !slot.commands.is_closed());
        self.sessions.push(Slot {
            name: Rc::clone(&name),
            loading: past.clone(),
            commands: tx,
            ended,
        });
        self.tasks.spawn_local(live::run(Opening {
            peer: Rc::clone(&self.peer),
            load: Arc::clone(&self.load),
            cwd,
            past,
            request,
            name,
            commands,
            end,
            stopping: self.stopping.subscribe(),
        }));
        Ok(())
    }

    /// Hands `command` to the session `params` names.
    fn command(&self, params: &Value, command: Command) -> Result<(), Failure> {
        let slot = self.sessions.iter().find(|slot| slot.is(params));
        let sent = slot.is_some_and(|slot| slot.commands.send(command).is_ok());
        sent.then_some(()).ok_or_else(|| {
            let data = json!({"sessionId": params["sessionId"]});
            Failure::new(rpc::NOT_FOUND, text::UNKNOWN_SESSION).with_data(data)
        })
    }
}

fn working_dir(params: &Value) -> Result<PathBuf, Failure> {
    let cwd = params["cwd"].as_str().map(PathBuf::from);
    let cwd = cwd.filter(|cwd| cwd.is_absolute() && cwd.is_dir());
    cwd.ok_or_else(|| Failure::new(rpc::INVALID_PARAMS, text::BAD_CWD))
}

impl Slot {
    /// This is the session `params` names.
    fn is(&self, params: &Value) -> bool {
        let name = self.name.borrow();
        !name.is_empty() && params["sessionId"] == name.as_str()
    }
}
