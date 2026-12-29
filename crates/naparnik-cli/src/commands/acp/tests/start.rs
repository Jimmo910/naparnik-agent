//! A session that takes long to start.

#![cfg(test)]

use std::pin::pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};

use naparnik_core::protocol::Event;
use naparnik_core::session::{
    JournalSink as _, JournalWriter, LockError, SessionLock, SessionMeta, journal_path,
    list_sessions,
};
use tokio::sync::{mpsc::Sender, oneshot};

use super::*;
use crate::commands::acp::live;

/// `load`, whose second call and later ones block their thread: they report to the receiver and
/// wait for the sender.
fn slow_after_the_first(load: Load) -> (Load, UnboundedReceiver<()>, mpsc::Sender<()>) {
    let (report, blocked) = unbounded_channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(released);
    let called = AtomicBool::new(false);
    let slow = move |cwd: &Path| -> anyhow::Result<Context> {
        if called.swap(true, Ordering::SeqCst) {
            report.send(())?;
            released.lock().unwrap().recv_timeout(WAIT)?;
        }
        load(cwd)
    };
    (Arc::new(slow), blocked, release)
}

impl Client {
    fn open(&mut self, id: u64) {
        let params = json!({"cwd": self.cwd.to_str().unwrap(), "mcpServers": []});
        self.request(id, "session/new", &params);
    }
}

/// A saved message without a remote conversation. Uses the first, unblocked settings read.
fn saved_session(place: &Place, load: &Load) -> String {
    let ctx = load(&place.project()).unwrap();
    let meta = SessionMeta::new(
        ctx.cwd,
        ctx.config.project_root,
        ctx.config.settings.base_url,
    );
    JournalWriter::create(&place.data(), &meta)
        .unwrap()
        .event(&Event::user("вопрос".into()))
        .unwrap();
    meta.session_id
}

fn queue_requests(input: &Sender<rpc::Line>, request: Value) {
    let init = json!({"method":"initialize", "id":1, "params":{"protocolVersion":1}});
    for mut request in [init, request] {
        request["jsonrpc"] = json!("2.0");
        let line = rpc::Line::Text(serde_json::to_vec(&request).unwrap());
        input.try_send(line).unwrap();
    }
}

#[tokio::test]
async fn closing_input_after_session_list_still_delivers_the_reply() {
    let place = Place::new();
    let load = place.load("https://example.invalid");
    let id = saved_session(&place, &load);
    let (input, lines) = channel(2);
    let list = json!({"method":"session/list", "id":2, "params":{}});
    queue_requests(&input, list);
    drop(input);

    let (reader, writer) = std::io::pipe().unwrap();
    let reading = std::thread::spawn(move || std::io::read_to_string(reader).unwrap());
    let out = Box::new(writer);
    let stop = std::future::pending();
    let serving = serve(lines, out, rpc::STALL, load, place.data(), stop);
    tokio::time::timeout(WAIT, serving).await.unwrap();
    let output = reading.join().unwrap();
    let replies: Vec<Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 2, "{output}");
    assert_eq!(replies[1]["id"], 2);
    let sessions = &replies[1]["result"]["sessions"];
    assert_eq!(sessions[0]["sessionId"], id.as_str());
}

#[tokio::test]
async fn an_interrupt_ends_the_server_while_a_load_waits_for_disk() {
    let place = Place::new();
    let (load, mut blocked, release) = slow_after_the_first(place.load("https://example.invalid"));
    let id = saved_session(&place, &load);
    let (input, lines) = channel(2);
    let params = json!({"cwd":place.project(), "sessionId":id});
    let open = json!({"method":"session/load", "id":2, "params":params});
    queue_requests(&input, open);
    let stop = async { blocked.recv().await.unwrap() };
    let out = Box::new(std::io::sink());
    let serving = serve(lines, out, rpc::STALL, load, place.data(), stop);
    let result = tokio::time::timeout(Duration::from_secs(5), serving).await;
    release.send(()).unwrap();
    result.unwrap();
}

#[tokio::test]
async fn shutdown_stops_waiting_for_a_list_and_an_already_closed_load() {
    let place = Place::new();
    let (load, mut blocked, release) = slow_after_the_first(place.load("https://example.invalid"));
    let id = saved_session(&place, &load);
    let (out, mut replies) = unbounded_channel();
    let mut server = super::super::Server::new(rpc::Peer::new(out), load, place.data());
    let (listed, started) = oneshot::channel();
    let (finish, disk) = mpsc::channel();
    let local = tokio::task::LocalSet::new();
    let serving = local.run_until(async move {
        let params = json!({"cwd":place.project(), "sessionId":id});
        server.open(json!(1), &params, Some(id)).unwrap();
        blocked.recv().await.unwrap();
        server.close_session(json!(2), &params);
        let answer = replies.recv().await.unwrap();
        assert!(answer.contains(text::LOAD_CANCELLED));
        server
            .list_sessions(json!(3), &json!({}), move |_, _| {
                listed.send(()).unwrap();
                disk.recv_timeout(WAIT).unwrap();
                json!({"sessions":[]})
            })
            .unwrap();
        started.await.unwrap();
        server.close().await;
    });
    let ended = tokio::time::timeout(Duration::from_secs(5), serving).await;
    release.send(()).unwrap();
    finish.send(()).unwrap();
    ended.unwrap();
}

#[tokio::test]
async fn loading_yields_with_the_journal_locked_before_starting_the_session() {
    let place = Place::new();
    let root = place.root();
    // With this key a session start would fail immediately.
    let load: Load =
        Arc::new(move |_| Context::fixture(&root, "https://example.invalid", "bad key"));
    let id = saved_session(&place, &load);
    let path = journal_path(&place.data(), &id).unwrap();
    let cwd = place.project();
    {
        let mut start = pin!(live::start(&load, &cwd, Some(&id), Default::default()));
        tokio::select! {
            biased;
            _ = &mut start => panic!("session started before the cancellation point"),
            () = std::future::ready(()) => {}
        }
        assert!(matches!(
            SessionLock::acquire(&path),
            Err(LockError::Held { .. })
        ));
    }
    SessionLock::acquire(&path).unwrap();
}

#[tokio::test]
async fn closing_during_load_skips_history_and_allows_an_immediate_reload() {
    let place = Place::new();
    let (load, mut blocked, release) = slow_after_the_first(place.load("https://example.invalid"));
    let id = saved_session(&place, &load);
    connect(&place, load, async |mut client| {
        client.initialize().await;
        let params = json!({"cwd": client.cwd, "sessionId": id});
        client.request(2, "session/load", &params);
        blocked.recv().await.unwrap();

        // Only close may address the session before the load has answered.
        client.prompt(3, &id);
        assert_eq!(client.error(&json!(3)).await, rpc::NOT_FOUND);
        let mode = json!({"sessionId": id, "modeId": "plan"});
        client.request(4, "session/set_mode", &mode);
        assert_eq!(client.error(&json!(4)).await, rpc::NOT_FOUND);

        client.request(5, "session/close", &json!({"sessionId": id}));
        assert_eq!(client.error(&json!(2)).await, rpc::INVALID_REQUEST);
        release.send(()).unwrap();
        let closed = client.reply().await;
        assert_eq!(closed["id"], 5);
        assert_eq!(closed["result"], json!({}));
        assert!(client.updates.is_empty(), "{:?}", client.updates);

        client.request(6, "session/load", &params);
        blocked.recv().await.unwrap();
        release.send(()).unwrap();
        let loaded = client.reply().await;
        assert_eq!(loaded["id"], 6);
        assert!(loaded["result"].is_object(), "{loaded}");
        let history = client.updates("user_message_chunk");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0]["content"]["text"], "вопрос");
    })
    .await;
}

#[tokio::test]
async fn closing_a_load_with_the_lock_held_preserves_the_journal() {
    let place = Place::new();
    let (load, mut blocked, release) = slow_after_the_first(place.load("https://example.invalid"));
    let id = saved_session(&place, &load);
    let path = journal_path(&place.data(), &id).unwrap();
    let before = std::fs::read(&path).unwrap();
    let (out, mut written) = unbounded_channel();
    let (client, commands) = unbounded_channel();
    let (end, _ended) = oneshot::channel();
    let (_keep_open, stopping) = tokio::sync::watch::channel(());
    let mut serving = pin!(live::run(live::Opening {
        peer: Rc::new(rpc::Peer::new(out)),
        load,
        cwd: place.project(),
        past: Some(id),
        request: json!(2),
        name: Rc::default(),
        commands,
        end,
        stopping,
    }));
    tokio::select! {
        () = &mut serving => panic!("served before the start"),
        report = blocked.recv() => report.unwrap(),
    }
    release.send(()).unwrap();
    // Let the engine append its first event without polling the task that publishes history.
    let started = async {
        while std::fs::read(&path).unwrap().len() == before.len() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(WAIT, started).await.unwrap();
    assert!(matches!(
        SessionLock::acquire(&path),
        Err(LockError::Held { .. })
    ));
    drop(client);
    tokio::time::timeout(WAIT, serving).await.unwrap();

    let _lock = SessionLock::acquire(&path).unwrap();
    assert!(std::fs::read(&path).unwrap().starts_with(&before));
    let reply: Value = serde_json::from_str(&written.try_recv().unwrap()).unwrap();
    assert_eq!(reply["id"], 2);
    assert_eq!(reply["error"]["code"], rpc::INVALID_REQUEST);
    assert_eq!(reply["error"]["message"], text::LOAD_CANCELLED);
    assert!(written.try_recv().is_err());
}

#[tokio::test]
async fn the_other_sessions_go_on_while_one_starts() {
    let place = Place::new();
    let server = MockServer::start();
    let answer = SseBuilder::answer("u1", "a1", "Готово.");
    expect_message(&server, MockResponse::sse(answer.into_bytes()));
    expect_budget(&server);
    let (load, mut blocked, release) = slow_after_the_first(place.load(&server.url()));
    connect(&place, load, async |mut client| {
        let first = client.started().await;
        client.open(3);
        blocked.recv().await.unwrap();

        client.prompt(4, &first);
        let reply = client.reply().await;
        assert_eq!(reply["id"], 4, "{reply}");
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");

        release.send(()).unwrap();
        let reply = client.reply().await;
        assert_eq!(reply["id"], 3, "{reply}");
        let second = reply["result"]["sessionId"].as_str().unwrap();
        assert_ne!(second, first);
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn a_cancel_and_a_close_work_while_another_session_starts() {
    let place = Place::new();
    let server = MockServer::start();
    let pause = Arc::new(Notify::new());
    expect_message(&server, paused_answer(&pause));
    let (load, mut blocked, release) = slow_after_the_first(place.load(&server.url()));
    connect(&place, load, async |mut client| {
        let first = client.started().await;
        client.prompt(3, &first);
        while !client.shown().contains("Начал") {
            let message = client.next().await;
            client.updates.push(message["params"]["update"].clone());
        }
        client.open(4);
        blocked.recv().await.unwrap();

        client.cancel(&first);
        let reply = client.reply().await;
        assert_eq!(reply["id"], 3, "{reply}");
        assert_eq!(reply["result"]["stopReason"], "cancelled", "{reply}");
        pause.notify_one();
        client.request(5, "session/close", &json!({"sessionId": first}));
        let reply = client.reply().await;
        assert_eq!(reply["id"], 5, "{reply}");

        release.send(()).unwrap();
        let reply = client.reply().await;
        assert_eq!(reply["id"], 4, "{reply}");
    })
    .await;
    server.verify();
    // Nothing of either session is left running.
    for session in list_sessions(&place.data()) {
        SessionLock::acquire(&session.path).unwrap();
    }
}

/// A client that leaves while a session starts. The server of the tests is a Unix one here: a
/// shell writes its process id and becomes it.
#[cfg(unix)]
mod left {
    use super::*;
    use crate::mcp::{self, StartingServers};

    /// Adds the repository's MCP test server to the settings of `place`; the file it writes its
    /// process id to. The server is built beside this test by `cargo test --workspace`.
    fn with_mcp_server(place: &Place) -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        // How deep the test lies below the profile's directory depends on the version of cargo.
        let mut near = exe.ancestors().map(|dir| dir.join("mcp-test-server"));
        let server = near.find(|path| path.is_file());
        let server = server.expect("no mcp-test-server: test the whole workspace");
        let pid = place.root().join("mcp.pid");
        let root = place.root();
        let config = Dirs::from_bases(&root.join("settings"), &root.join("data")).config;
        std::fs::create_dir_all(&config).unwrap();
        let settings = format!(
            "[mcp_servers.t]\ncommand = \"sh\"\n\
             args = [\"-c\", 'echo $$ > \"$0\"; exec \"$1\"', '{}', '{}']\n",
            pid.display(),
            server.display()
        );
        std::fs::write(config.join("config.toml"), settings).unwrap();
        pid
    }

    /// Whether the process of `pid_file` runs (a zombie counts as gone).
    fn running(pid_file: &Path) -> bool {
        let pid = std::fs::read_to_string(pid_file).unwrap();
        let mut ps = std::process::Command::new("ps");
        let out = ps.args(["-o", "stat=", "-p", pid.trim()]).output().unwrap();
        let state = String::from_utf8_lossy(&out.stdout);
        !state.trim().is_empty() && !state.trim().starts_with('Z')
    }

    async fn gone(pid_file: &Path) {
        let ended = async {
            while running(pid_file) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let ended = tokio::time::timeout(WAIT, ended).await;
        ended.expect("the MCP server is still running");
    }

    #[tokio::test]
    async fn a_start_that_ends_after_the_client_left_leaves_nothing() {
        let place = Place::new();
        let pid_file = with_mcp_server(&place);
        let (load, mut blocked, release) =
            slow_after_the_first(place.load("https://example.invalid"));
        // Spend the call that does not block.
        load(&place.project()).unwrap();
        let (out, _written) = unbounded_channel();
        let (client, commands) = unbounded_channel();
        let (end, _ended) = oneshot::channel();
        let (_keep_open, stopping) = tokio::sync::watch::channel(());
        let mut serving = pin!(live::run(live::Opening {
            peer: Rc::new(rpc::Peer::new(out)),
            load,
            cwd: place.project(),
            past: None,
            request: json!(1),
            name: Rc::default(),
            commands,
            end,
            stopping,
        }));
        // The start waits for its settings.
        tokio::select! {
            () = &mut serving => panic!("served before the start"),
            report = blocked.recv() => report.unwrap(),
        }
        drop(client);
        // One step of the session: it sees that the client is gone and waits for the start.
        tokio::select! {
            biased;
            () = &mut serving => panic!("did not wait for the start"),
            () = std::future::ready(()) => {}
        }
        release.send(()).unwrap();
        serving.await;

        let sessions = list_sessions(&place.data());
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        SessionLock::acquire(&sessions[0].path).unwrap();
        gone(&pid_file).await;
    }

    #[tokio::test]
    async fn a_start_that_is_stuck_loses_its_mcp_servers() {
        let place = Place::new();
        let pid_file = with_mcp_server(&place);
        let ctx = place.load("https://example.invalid")(&place.project()).unwrap();
        let servers = StartingServers::default();
        let manager = mcp::spawn_into(&ctx, servers.clone()).await.unwrap();
        assert!(running(&pid_file));
        // Holds the servers and never ends.
        let starting = tokio::spawn(async move {
            let _held = manager;
            std::future::pending().await
        });
        let wait = tokio::time::sleep(Duration::from_millis(100));
        live::abandon(starting, servers, wait).await;
        gone(&pid_file).await;
    }
}
