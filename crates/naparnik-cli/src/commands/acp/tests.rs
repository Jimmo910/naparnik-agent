//! A client on pipes against the server, whose engine talks to the mock API.

mod attachments;
mod past;
mod slash;
mod start;
mod stopped;

use std::io::{BufRead as _, BufReader, PipeWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::config::{Dirs, KeyLookupError};
use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, channel, unbounded_channel};

use super::{Load, rpc, serve, text};
use crate::context::Context;

const CONVERSATION: &str = "00000000-0000-4000-8000-000000000001";
const WAIT: Duration = Duration::from_secs(60);

/// The editor's side; dropping it closes the connection.
struct Client {
    input: PipeWriter,
    messages: UnboundedReceiver<Value>,
    /// The notifications received so far.
    updates: Vec<Value>,
    cwd: PathBuf,
}

impl Client {
    fn line(&mut self, line: &str) {
        self.input
            .write_all(format!("{line}\n").as_bytes())
            .unwrap();
    }

    fn request(&mut self, id: u64, method: &str, params: &Value) {
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.line(&message.to_string());
    }

    fn prompt(&mut self, id: u64, session: &str) {
        self.say(id, session, "сделай");
    }

    fn say(&mut self, id: u64, session: &str, text: &str) {
        self.send(id, session, &json!([{"type": "text", "text": text}]));
    }

    fn send(&mut self, id: u64, session: &str, prompt: &Value) {
        let params = json!({"sessionId": session, "prompt": prompt});
        self.request(id, "session/prompt", &params);
    }

    fn cancel(&mut self, session: &str) {
        let params = json!({"sessionId": session});
        let message = json!({"jsonrpc": "2.0", "method": "session/cancel", "params": params});
        self.line(&message.to_string());
    }

    async fn next(&mut self) -> Value {
        self.messages.recv().await.expect("the server is gone")
    }

    /// The next message that is not an update.
    async fn reply(&mut self) -> Value {
        loop {
            let message = self.next().await;
            if message["method"] != "session/update" {
                return message;
            }
            self.updates.push(message["params"]["update"].clone());
        }
    }

    /// The code of the error that answers `id`.
    async fn error(&mut self, id: &Value) -> i64 {
        let reply = self.reply().await;
        assert_eq!(&reply["id"], id, "{reply}");
        reply["error"]["code"].as_i64().expect("an error")
    }

    async fn initialize(&mut self) -> Value {
        self.request(1, "initialize", &json!({"protocolVersion": 7}));
        self.reply().await["result"].take()
    }

    async fn session(&mut self) -> String {
        let params = json!({"cwd": self.cwd.to_str().unwrap(), "mcpServers": []});
        self.request(2, "session/new", &params);
        let reply = self.reply().await;
        let id = reply["result"]["sessionId"].as_str();
        id.unwrap_or_else(|| panic!("{reply}")).to_owned()
    }

    /// An initialized client with a session.
    async fn started(&mut self) -> String {
        self.initialize().await;
        self.session().await
    }

    fn updates(&self, kind: &str) -> Vec<&Value> {
        let updates = self.updates.iter();
        updates.filter(|u| u["sessionUpdate"] == kind).collect()
    }

    /// The text of the message shown to the user.
    fn shown(&self) -> String {
        let chunks = self.updates("agent_message_chunk").into_iter();
        chunks
            .filter_map(|chunk| chunk["content"]["text"].as_str())
            .collect()
    }

    /// Answers the permission request with its first option of this kind.
    fn choose(&mut self, request: &Value, kind: &str) {
        let options = request["params"]["options"].as_array().unwrap();
        let option = options.iter().find(|option| option["kind"] == kind);
        let outcome = json!({"outcome": "selected", "optionId": option.unwrap()["optionId"]});
        let result = json!({"outcome": outcome});
        let answer = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
        self.line(&answer.to_string());
    }
}

/// The directories of a test: `project` is the working directory.
struct Place(tempfile::TempDir);

impl Place {
    fn new() -> Self {
        let place = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir_all(place.project()).unwrap();
        place
    }

    fn root(&self) -> PathBuf {
        self.0.path().canonicalize().unwrap()
    }

    fn project(&self) -> PathBuf {
        self.root().join("project")
    }

    fn data(&self) -> PathBuf {
        let root = self.root();
        Dirs::from_bases(&root.join("settings"), &root.join("data")).data
    }

    fn load(&self, base: &str) -> Load {
        let (root, base) = (self.root(), base.to_owned());
        Arc::new(move |_: &Path| Context::fixture(&root, &base, "fake-key-acp"))
    }
}

/// Runs `script` as the client until it drops it, and the server until it has ended.
async fn connect(place: &Place, load: Load, script: impl AsyncFnOnce(Client)) {
    let (input_end, input) = std::io::pipe().unwrap();
    let (output_end, output) = std::io::pipe().unwrap();
    let (line_tx, lines) = channel(rpc::INPUT_QUEUE);
    std::thread::spawn(move || {
        rpc::read_lines(BufReader::new(input_end), rpc::MAX_LINE, &line_tx);
    });
    let (message_tx, messages) = unbounded_channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output_end).lines() {
            let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
            assert_eq!(message["jsonrpc"], "2.0");
            if message_tx.send(message).is_err() {
                return;
            }
        }
    });
    let client = Client {
        input,
        messages,
        updates: Vec::new(),
        cwd: place.project(),
    };
    let out = Box::new(output);
    let end = std::future::pending();
    let served = serve(lines, out, rpc::STALL, load, place.data(), end);
    let both = async { tokio::join!(served, script(client)) };
    tokio::time::timeout(WAIT, both).await.expect("timed out");
}

fn messages_path() -> String {
    format!("/public/v1/conversations/{CONVERSATION}/messages")
}

/// The first message of a conversation, answered with `response`.
fn expect_message(server: &MockServer, response: MockResponse) {
    let created = json!({"uuid": CONVERSATION, "create_time": "2026-12-17T15:43:28.664486+00:00"});
    server.expect_request(
        Expectation::post("/public/v1/conversations").respond(MockResponse::json(200, &created)),
    );
    server.expect_request(
        Expectation::post(&messages_path())
            .json_body_contains(json!({"parent_uuid": null, "role": "user"}))
            .respond(response),
    );
}

fn expect_budget(server: &MockServer) {
    let limit = json!({"used_percent": 1.0, "resets_at": null});
    let budget = json!({"limits": {"sliding_5h": limit, "weekly": limit}});
    server.expect_request(
        Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &budget)),
    );
}

/// The model writes `new.txt`; the result of the call has `status`. `answered`: the model goes on
/// with it; otherwise the result only closes the call of a stopped turn.
fn expect_write(server: &MockServer, status: &str, answered: bool) {
    let arguments = json!({"path": "new.txt", "content": "строка\n"}).to_string();
    let calls = [("c1", "write_file", arguments.as_str())];
    let first = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &calls, "tool_calls", None);
    expect_message(server, MockResponse::sse(first.into_bytes()));
    let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "write_file", status, Some("..."));
    let second = if answered {
        echo.assistant_start("a2", "t1")
            .text("a2", "Готово.")
            .assistant_final("a2", "t1", "Готово.", &[], "stop", None)
    } else {
        echo
    };
    server.expect_request(
        Expectation::post(&messages_path())
            .json_body_contains(json!({"parent_uuid": "a1", "role": "tool"}))
            .respond(MockResponse::sse(second.into_bytes())),
    );
}

/// The status of the only tool result sent to the model.
fn sent_status(server: &MockServer) -> Value {
    let sent = server.received();
    let mut results = sent.iter().filter(|r| r.path == messages_path());
    let last = results.next_back().unwrap();
    last.json()["content"][0]["status"].take()
}

/// The messages of [`paused_answer`].
const PAUSED_USER: &str = "00000011-0000-4000-8000-000000000000";
const PAUSED_ANSWER: &str = "00000012-0000-4000-8000-000000000000";

/// An answer that says "Начал" and goes on after `release`.
fn paused_answer(release: &Arc<Notify>) -> MockResponse {
    let (user, answer) = (PAUSED_USER, PAUSED_ANSWER);
    let begin = SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(answer, user)
        .text(answer, "Начал");
    let end = SseBuilder::new().assistant_final(answer, user, "Начал", &[], "stop", None);
    MockResponse::sse_paused(begin.into_bytes(), Arc::clone(release), end.into_bytes())
}

#[tokio::test]
async fn a_prompt_error_uses_the_session_proxy_exception() {
    if !crate::proxy::testing::in_proxy_child() {
        return;
    }
    let place = Place::new();
    let load = place.load("http://127.0.0.1:9");
    connect(&place, load, async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let reply = client.reply().await;
        assert_eq!(reply["id"], 3, "{reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains("напрямую, без прокси"), "{message}");
    })
    .await;
}

#[tokio::test]
async fn a_rate_limit_changes_only_the_prompt_error_message() {
    let place = Place::new();
    let server = MockServer::start();
    let retry = MockResponse::empty(429).header("Retry-After", "0");
    expect_message(&server, retry.clone());
    server.expect_request(Expectation::post(&messages_path()).respond(retry));
    let last = MockResponse::text(429, "slow").header("Retry-After", "300");
    server.expect_request(Expectation::post(&messages_path()).respond(last));
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let message = "ошибка сервера (HTTP 429): slow. Сервер просит отправлять запросы реже; \
                       подождите 5 минут и повторите";
        assert_eq!(
            client.reply().await,
            json!({"jsonrpc":"2.0","id":3,"error":{"code":-32603,"message":message}})
        );
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn a_prompt_streams_thoughts_and_text() {
    let place = Place::new();
    let server = MockServer::start();
    let answer = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .reasoning("a1", "думаю")
        .text("a1", "Привет, ")
        .text("a1", "мир")
        .assistant_final("a1", "u1", "Привет, мир", &[], "stop", None);
    expect_message(&server, MockResponse::sse(answer.into_bytes()));
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let hello = client.initialize().await;
        assert_eq!(hello["protocolVersion"], 1);
        assert_eq!(hello["authMethods"], json!([]));
        let capabilities = &hello["agentCapabilities"];
        assert_eq!(capabilities["loadSession"], true);
        assert_eq!(capabilities["sessionCapabilities"]["list"], json!({}));
        assert_eq!(capabilities["promptCapabilities"]["image"], true);

        let session = client.session().await;
        client.prompt(3, &session);
        let reply = client.reply().await;
        assert_eq!(reply["id"], 3);
        assert_eq!(reply["result"]["stopReason"], "end_turn");
        assert!(
            client.shown().ends_with("Привет, мир"),
            "{}",
            client.shown()
        );
        let thoughts = client.updates("agent_thought_chunk");
        assert_eq!(thoughts[0]["content"]["text"], "думаю");
        assert_eq!(client.updates("usage_update").len(), 1);
    })
    .await;
    server.verify();
}

fn expect_server_call(server: &MockServer, response: MockResponse) {
    let calls = [("s1", "RenameChat", "{}")];
    let first = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &calls, "tool_calls", None);
    expect_message(server, MockResponse::sse(first.into_bytes()));
    server.expect_request(Expectation::post(&messages_path()).respond(response));
}

fn assert_unfinished_call(client: &Client, id: &str) {
    let calls = client.updates("tool_call");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["toolCallId"], id);
    assert_eq!(calls[0]["status"], "in_progress");
    let updates = client.updates("tool_call_update");
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0]["toolCallId"], id);
    assert_eq!(updates[0]["status"], "failed");
    let note = &updates[0]["content"][0]["content"]["text"];
    assert_eq!(note, "Результат вызова неизвестен.");
}

#[tokio::test]
async fn a_failed_approval_send_closes_the_server_call_in_the_editor() {
    let place = Place::new();
    let server = MockServer::start();
    expect_server_call(&server, MockResponse::text(500, "server error"));
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        client.error(&json!(3)).await;
        assert_unfinished_call(&client, "s1");
    })
    .await;
    server.verify();
    assert_eq!(sent_status(&server), "accepted");
}

#[tokio::test]
async fn cancelling_after_server_progress_closes_the_call_before_the_prompt_reply() {
    stop_after_server_progress(false).await;
}

#[tokio::test]
async fn closing_after_server_progress_reports_an_unknown_result_once() {
    stop_after_server_progress(true).await;
}

async fn stop_after_server_progress(close: bool) {
    let place = Place::new();
    let server = MockServer::start();
    let release = Arc::new(Notify::new());
    // Progress itself has no ACP update. A delta after it tells the client when to cancel.
    let stream = SseBuilder::new()
        .progress("s1", "RenameChat")
        .assistant_start("a2", "a1")
        .reasoning("a2", "думаю");
    let paused = MockResponse::sse_paused(stream.into_bytes(), Arc::clone(&release), Vec::new());
    expect_server_call(&server, paused);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        while client.updates("agent_thought_chunk").is_empty() {
            let message = client.next().await;
            assert_eq!(message["method"], "session/update", "{message}");
            client.updates.push(message["params"]["update"].clone());
        }
        if close {
            client.request(4, "session/close", &json!({"sessionId": session}));
        } else {
            client.cancel(&session);
        }
        let reply = client.reply().await;
        release.notify_one();
        assert_eq!(reply["id"], 3);
        assert_eq!(reply["result"]["stopReason"], "cancelled");
        assert_unfinished_call(&client, "s1");
        if close {
            assert_eq!(client.reply().await["id"], 4);
            assert_eq!(client.updates("tool_call_update").len(), 1);
        }
    })
    .await;
    server.verify();
    assert_eq!(sent_status(&server), "accepted");
}

#[tokio::test]
async fn an_allowed_edit_is_made_and_shown_as_a_diff() {
    let place = Place::new();
    let server = MockServer::start();
    expect_write(&server, "ok", true);
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let request = client.reply().await;
        assert_eq!(request["method"], "session/request_permission");
        let call = &request["params"]["toolCall"];
        assert_eq!(call["toolCallId"], "c1");
        let diff = &call["content"][1];
        assert_eq!(diff["type"], "diff", "{call}");
        assert_eq!(diff["oldText"], Value::Null);
        assert_eq!(diff["newText"], "строка\n");
        let started = client.updates("tool_call")[0];
        assert_eq!(started["kind"], "edit");
        let file = client.cwd.join("new.txt");
        assert_eq!(started["locations"][0]["path"], file.to_str().unwrap());
        assert!(!file.exists());

        client.choose(&request, "allow_once");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        let done = client.updates("tool_call_update").pop().unwrap();
        assert_eq!(done["status"], "completed");
        assert_eq!(done["content"][0]["type"], "diff");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "строка\n");
    })
    .await;
    server.verify();
    assert_eq!(sent_status(&server), "ok");
}

/// The project's own `allow` does not count without trust, and the user is told how to give it.
#[tokio::test]
async fn an_untrusted_project_still_asks_and_a_refusal_changes_nothing() {
    let place = Place::new();
    let settings = place.project().join(".naparnik");
    std::fs::create_dir_all(&settings).unwrap();
    let allow = "[permissions]\nallow = [\"write_file\", \"edit_file\"]\n";
    std::fs::write(settings.join("config.toml"), allow).unwrap();
    let server = MockServer::start();
    expect_write(&server, "rejected", true);
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let request = client.reply().await;
        assert_eq!(request["method"], "session/request_permission");
        assert!(client.shown().contains(text::NOT_TRUSTED));
        client.choose(&request, "reject_once");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        let done = client.updates("tool_call_update").pop().unwrap();
        assert_eq!(done["status"], "failed");
    })
    .await;
    server.verify();
    assert_eq!(sent_status(&server), "rejected");
    assert!(!place.project().join("new.txt").exists());
}

#[tokio::test]
async fn a_connection_closed_at_a_question_is_a_refusal() {
    let place = Place::new();
    let server = MockServer::start();
    expect_write(&server, "rejected", false);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let request = client.reply().await;
        assert_eq!(request["method"], "session/request_permission");
        drop(client.input);
        let update = client.messages.recv().await.unwrap();
        assert_not_run(&update["params"]["update"], "c1");
        let reply = client.messages.recv().await.unwrap();
        assert_eq!(reply["id"], 3);
        assert_eq!(reply["result"]["stopReason"], "cancelled");
    })
    .await;
    server.verify();
    assert_eq!(sent_status(&server), "rejected");
    assert!(!place.project().join("new.txt").exists());
}

fn assert_not_run(update: &Value, id: &str) {
    assert_eq!(update["sessionUpdate"], "tool_call_update");
    assert_eq!(update["toolCallId"], id);
    assert_eq!(update["status"], "failed");
    let content = &update["content"];
    let text = content[0]["content"]["text"].as_str().unwrap();
    assert!(
        text.contains("Ход прерван до запуска инструмента"),
        "{text}"
    );
    assert!(!content.to_string().contains("Результат вызова неизвестен"));
}

/// The editor sees each refusal once, before the prompt reply.
async fn close_before_run(client: &mut Client, session: &str, ids: &[&str]) {
    client.request(4, "session/close", &json!({"sessionId": session}));
    let reply = client.reply().await;
    assert_eq!(reply["id"], 3);
    assert_eq!(reply["result"]["stopReason"], "cancelled");
    let calls = client.updates("tool_call");
    assert_eq!(calls.len(), ids.len());
    let updates = client.updates("tool_call_update");
    let count = updates.len();
    let mut terminal = updates.into_iter().filter(|u| u["status"] != "in_progress");
    for (call, id) in calls.into_iter().zip(ids) {
        assert_eq!(call["toolCallId"], *id);
        assert_eq!(call["status"], "in_progress");
        assert_not_run(terminal.next().unwrap(), id);
    }
    assert!(terminal.next().is_none());
    assert_eq!(client.reply().await["id"], 4);
    assert_eq!(client.updates("tool_call_update").len(), count);
}

#[tokio::test]
async fn closing_at_a_question_ends_the_open_call_before_the_prompt_reply() {
    let place = Place::new();
    let server = MockServer::start();
    expect_write(&server, "rejected", false);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        assert_eq!(client.reply().await["method"], "session/request_permission");
        close_before_run(&mut client, &session, &["c1"]).await;
        assert_eq!(client.updates("tool_call_update").len(), 1);
    })
    .await;
    server.verify();
    assert_eq!(sent_status(&server), "rejected");
}

#[tokio::test]
async fn a_cancel_at_a_question_ends_the_turn_without_the_answer() {
    let place = Place::new();
    let server = MockServer::start();
    expect_write(&server, "rejected", false);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let request = client.reply().await;
        client.cancel(&session);
        assert_eq!(client.reply().await["result"]["stopReason"], "cancelled");
        // Too late: nobody waits for it.
        client.choose(&request, "allow_once");
    })
    .await;
    server.verify();
    assert!(!place.project().join("new.txt").exists());
}

fn write_args(path: &str) -> String {
    json!({"path": path, "content": "x"}).to_string()
}

/// A second write holds up both calls, even if the first is already approved.
fn expect_interrupted_pair(server: &MockServer, name: &str, args: &str) {
    let second = write_args("two.txt");
    let calls = [("c1", name, args), ("c2", "write_file", second.as_str())];
    let asked = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &calls, "tool_calls", None);
    expect_message(server, MockResponse::sse(asked.into_bytes()));
    let echo = SseBuilder::new()
        .tool_message("t1", "a1", "c1", name, "rejected", Some("..."))
        .tool_message("t2", "t1", "c2", "write_file", "rejected", Some("..."));
    server.expect_request(
        Expectation::post(&messages_path())
            .json_body_contains(json!({"parent_uuid": "a1", "role": "tool"}))
            .respond(MockResponse::sse(echo.into_bytes())),
    );
}

#[tokio::test]
async fn closing_at_the_second_question_leaves_both_writes_unstarted() {
    let place = Place::new();
    let server = MockServer::start();
    expect_interrupted_pair(&server, "write_file", &write_args("one.txt"));
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let first = client.reply().await;
        assert_eq!(first["params"]["toolCall"]["toolCallId"], "c1");
        client.choose(&first, "allow_once");
        let second = client.reply().await;
        assert_eq!(second["params"]["toolCall"]["toolCallId"], "c2");
        close_before_run(&mut client, &session, &["c1", "c2"]).await;
    })
    .await;
    server.verify();
    assert!(!place.project().join("one.txt").exists());
    assert!(!place.project().join("two.txt").exists());
    let sent = server.received();
    let closing = sent.last().unwrap().json();
    let results = closing["content"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    for result in results {
        assert_eq!(result["status"], "rejected");
        assert_eq!(
            result["content"],
            "The call was not run because the turn was interrupted"
        );
    }
}

#[tokio::test]
async fn closing_before_sending_server_approval_reports_the_call_as_not_run() {
    let place = Place::new();
    let server = MockServer::start();
    expect_interrupted_pair(&server, "RenameChat", "{}");
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let question = client.reply().await;
        assert_eq!(question["params"]["toolCall"]["toolCallId"], "c2");
        close_before_run(&mut client, &session, &["c1", "c2"]).await;
    })
    .await;
    server.verify();
    assert_eq!(sent_status(&server), "rejected");
}

/// The engine also closes the call it has not started; the client is not told of it.
#[tokio::test]
async fn a_cancel_at_the_first_of_two_calls_says_nothing_of_the_second() {
    let place = Place::new();
    let server = MockServer::start();
    expect_interrupted_pair(&server, "write_file", &write_args("one.txt"));
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        client.reply().await;
        client.cancel(&session);
        assert_eq!(client.reply().await["result"]["stopReason"], "cancelled");
        let updates = client.updates("tool_call_update");
        assert!(!updates.is_empty());
        assert!(
            updates.iter().all(|u| u["toolCallId"] == "c1"),
            "{updates:?}"
        );
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn an_attached_secret_file_is_not_sent() {
    let place = Place::new();
    let server = MockServer::start();
    let answer = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Ок")
        .assistant_final("a1", "u1", "Ок", &[], "stop", None);
    expect_message(&server, MockResponse::sse(answer.into_bytes()));
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        let file = |uri: &str, text: &str| {
            let resource = json!({"uri": uri, "text": text});
            json!({"type": "resource", "resource": resource})
        };
        let prompt = json!([
            file("file:///p/.env", "fake-closed-text"),
            file("file:///outside/notes.txt", "fake-open-text"),
        ]);
        let params = json!({"sessionId": session, "prompt": prompt});
        client.request(3, "session/prompt", &params);
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        let note = text::file_closed("/p/.env");
        assert!(client.shown().contains(&note), "{}", client.shown());
    })
    .await;
    server.verify();
    let received = server.received();
    let sent = received.iter().find(|r| r.path == messages_path()).unwrap();
    let body = sent.json().to_string();
    assert!(!body.contains("fake-closed-text"), "{body}");
    assert!(body.contains("fake-open-text"), "{body}");
    assert!(body.contains("This file is closed"), "{body}");
}

/// A client that is there but takes no answers: the program must not wait for it for ever.
async fn served_to_a_deaf_client(reading_end_kept: bool) {
    let place = Place::new();
    let (input_end, mut input) = std::io::pipe().unwrap();
    let (output_end, output) = std::io::pipe().unwrap();
    let (line_tx, lines) = channel(rpc::INPUT_QUEUE);
    std::thread::spawn(move || {
        rpc::read_lines(BufReader::new(input_end), rpc::MAX_LINE, &line_tx);
    });
    let output_end = reading_end_kept.then_some(output_end);
    // Every line is answered; the answers fit neither the pipe nor the queue. The input stays
    // open: it is returned to the handle.
    let writing = std::thread::spawn(move || {
        let _ = input.write_all("{\n".repeat(5000).as_bytes());
        input
    });
    let load = place.load("https://example.invalid");
    let stall = Duration::from_millis(500);
    let out = Box::new(output);
    let end = std::future::pending();
    let served = serve(lines, out, stall, load, place.data(), end);
    let ended = tokio::time::timeout(WAIT, served).await;
    assert!(ended.is_ok(), "the server waits for a deaf client");
    // Releases the thread that writes.
    drop(output_end);
    drop(writing);
}

#[tokio::test]
async fn a_client_that_does_not_read_is_taken_for_gone() {
    served_to_a_deaf_client(true).await;
}

#[tokio::test]
async fn a_failed_write_ends_the_connection() {
    served_to_a_deaf_client(false).await;
}

#[tokio::test]
async fn one_prompt_at_a_time_and_a_cancel_stops_it() {
    let place = Place::new();
    let server = MockServer::start();
    let release = Arc::new(Notify::new());
    expect_message(&server, paused_answer(&release));
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        while !client.shown().contains("Начал") {
            let message = client.next().await;
            client.updates.push(message["params"]["update"].clone());
        }
        client.prompt(4, &session);
        assert_eq!(client.error(&json!(4)).await, rpc::INVALID_REQUEST);
        client.cancel(&session);
        let reply = client.reply().await;
        assert_eq!(reply["id"], 3);
        assert_eq!(reply["result"]["stopReason"], "cancelled");
        release.notify_one();
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn the_next_line_collects_finished_tasks() {
    let place = Place::new();
    let (out, _lines) = unbounded_channel();
    let load = place.load("https://example.invalid");
    let mut server = super::Server::new(rpc::Peer::new(out), load, place.data());
    let finished = server.tasks.spawn(async {});
    while !finished.is_finished() {
        tokio::task::yield_now().await;
    }
    server.line(rpc::Line::Text(Vec::new()));
    assert!(server.tasks.is_empty());
}

#[tokio::test]
async fn sessions_live_side_by_side_until_closed() {
    let place = Place::new();
    let load = place.load("https://example.invalid");
    connect(&place, load, async |mut client| {
        let first = client.started().await;
        let second = client.session().await;
        assert_ne!(first, second);

        let mode = |mode: &str| json!({"sessionId": second, "modeId": mode});
        client.request(3, "session/set_mode", &mode("plan"));
        assert_eq!(client.reply().await["result"], json!({}));
        // The settings of the user do not start in it.
        client.request(4, "session/set_mode", &mode("full-auto"));
        assert_eq!(client.error(&json!(4)).await, rpc::INVALID_PARAMS);

        client.request(5, "session/close", &json!({"sessionId": first}));
        assert_eq!(client.reply().await["result"], json!({}));
        client.prompt(6, &first);
        assert_eq!(client.error(&json!(6)).await, rpc::NOT_FOUND);
    })
    .await;
}

#[tokio::test]
async fn wrong_input_gets_the_right_error() {
    let place = Place::new();
    let load = place.load("https://example.invalid");
    connect(&place, load, async |mut client| {
        for (line, code) in [
            ("{", rpc::PARSE_ERROR),
            ("[]", rpc::INVALID_REQUEST),
            ("7", rpc::INVALID_REQUEST),
            (r#"{"id": 1, "method": "initialize"}"#, rpc::INVALID_REQUEST),
            (r#"{"jsonrpc": "2.0", "id": 1}"#, rpc::INVALID_REQUEST),
        ] {
            client.line(line);
            assert_eq!(client.error(&Value::Null).await, code, "{line}");
        }
        client.request(1, "session/new", &json!({}));
        assert_eq!(client.error(&json!(1)).await, rpc::INVALID_REQUEST);
        client.request(1, "initialize", &json!({}));
        assert_eq!(client.error(&json!(1)).await, rpc::INVALID_PARAMS);

        client.initialize().await;
        // Neither is answered.
        client.line(r#"{"jsonrpc": "2.0", "method": "unknown"}"#);
        client.line(r#"{"jsonrpc": "2.0", "id": 99, "result": {}}"#);
        let missing = client.cwd.join("missing");
        for (method, params, code) in [
            ("session/unknown", json!({}), rpc::METHOD_NOT_FOUND),
            ("session/load", json!({}), rpc::INVALID_PARAMS),
            ("session/list", json!({"cwd": "."}), rpc::INVALID_PARAMS),
            (
                "authenticate",
                json!({"methodId": "x"}),
                rpc::INVALID_PARAMS,
            ),
            ("session/new", json!({"cwd": "."}), rpc::INVALID_PARAMS),
            (
                "session/new",
                json!({"cwd": missing.to_str().unwrap()}),
                rpc::INVALID_PARAMS,
            ),
            ("session/prompt", json!({"prompt": []}), rpc::INVALID_PARAMS),
        ] {
            client.request(5, method, &params);
            assert_eq!(client.error(&json!(5)).await, code, "{method} {params}");
        }
        client.prompt(6, "unknown");
        assert_eq!(client.error(&json!(6)).await, rpc::NOT_FOUND);
    })
    .await;
}

#[tokio::test]
async fn without_a_key_the_error_says_how_to_save_it() {
    let place = Place::new();
    let load: Load =
        Arc::new(|_: &Path| -> anyhow::Result<Context> { Err(KeyLookupError::Missing.into()) });
    connect(&place, load, async |mut client| {
        client.initialize().await;
        let params = json!({"cwd": client.cwd.to_str().unwrap(), "mcpServers": []});
        client.request(2, "session/new", &params);
        let reply = client.reply().await;
        assert_eq!(reply["error"]["code"], rpc::AUTH_REQUIRED);
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains("naparnik login"), "{message}");
    })
    .await;
}
