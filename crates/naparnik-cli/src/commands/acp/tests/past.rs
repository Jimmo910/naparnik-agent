//! `session/load` and `session/list`.

#![cfg(test)]

use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{CallStatus, Event, Op, ToolCallInfo, ToolKind};
use naparnik_core::rewind;
use naparnik_core::session::{
    JournalSink as _, JournalWriter, SessionLock, SessionMeta, SessionState, journal_path,
    read_journal,
};
use naparnik_core::slash::{self, Command};

use super::super::sessions::{MAX_HISTORY, list, replay};
use super::super::view::View;
use super::*;

const UNKNOWN: &str = "20260101T000000Z-aaaaaa";

fn user(text: &str) -> Event {
    Event::user(text.into())
}

fn answer(text: &str, tool_calls: Vec<ToolCallInfo>) -> Event {
    Event::AssistantMessage {
        uuid: "a".into(),
        text: text.into(),
        tool_calls,
        perhaps_cut: false,
    }
}

/// A question, a call that read a file, a call that was cut off and the answer.
fn talk() -> Vec<Event> {
    let call = |id: &str| ToolCallInfo {
        id: id.into(),
        name: "read_file".into(),
        arguments: json!({"path": "a.txt"}).to_string(),
    };
    let started = |id: &str| Event::ToolCallStarted {
        call_id: id.into(),
        name: "read_file".into(),
        summary: "a.txt".into(),
        kind: ToolKind::Client,
    };
    vec![
        user("вопрос"),
        answer("", vec![call("c1"), call("c2")]),
        started("c1"),
        Event::ToolCallFinished {
            call_id: "c1".into(),
            status: CallStatus::Ok,
            output_preview: "строка".into(),
            missing: false,
        },
        started("c2"),
        answer("ответ\u{202e}", Vec::new()),
    ]
}

impl Place {
    /// Saves a session of the directory `cwd` whose last message is `a2`; returns its id.
    fn save(&self, cwd: &Path, base: &str, events: &[Event]) -> String {
        self.save_mode(cwd, base, events, PermissionMode::FullAuto)
    }

    fn save_mode(&self, cwd: &Path, base: &str, events: &[Event], mode: PermissionMode) -> String {
        let meta = SessionMeta::new(cwd.to_path_buf(), cwd.to_path_buf(), base.to_owned());
        let mut journal = JournalWriter::create(&self.data(), &meta).unwrap();
        for event in events {
            journal.event(event).unwrap();
        }
        let state = SessionState {
            conversation_uuid: Some(CONVERSATION.into()),
            leaf_uuid: Some("a2".into()),
            unconfirmed_calls: Vec::new(),
            pending_calls: Vec::new(),
            preamble_due: false,
            mode,
            title: None,
            extra_dirs: Vec::new(),
        };
        journal.state(&state).unwrap();
        meta.session_id
    }

    pub(super) fn journal(&self, id: &str) -> PathBuf {
        journal_path(&self.data(), id).unwrap()
    }
}

impl Client {
    fn load(&mut self, id: u64, session: &str) {
        let cwd = self.cwd.to_str().unwrap();
        let params = json!({"cwd": cwd, "mcpServers": [], "sessionId": session});
        self.request(id, "session/load", &params);
    }
}

#[tokio::test]
async fn loading_a_plan_keeps_it_and_shows_how_to_leave_it_before_the_first_prompt() {
    let place = Place::new();
    let server = MockServer::start();
    let id = place.save_mode(
        &place.project(),
        &server.url(),
        &talk(),
        PermissionMode::Plan,
    );
    let load = place.load(&server.url());
    let skipping: Load = Arc::new(move |cwd| {
        let mut ctx = load(cwd)?;
        ctx.config.settings.skip_all_confirmations = true;
        Ok(ctx)
    });
    super::stopped::expect_check(&server);
    connect(&place, skipping, async |mut client| {
        client.initialize().await;
        client.load(2, &id);
        let reply = client.reply().await;
        assert_eq!(reply["result"]["modes"]["currentModeId"], "plan", "{reply}");
        let modes = reply["result"]["modes"]["availableModes"]
            .as_array()
            .unwrap();
        assert!(
            modes.iter().any(|mode| mode["id"] == "full-auto"),
            "{reply}"
        );
        let shown = client.shown();
        let hint = "Сессия продолжается в режиме plan. Для выхода выберите режим ask в редакторе.";
        assert_eq!(shown.matches(hint).count(), 1, "{shown}");
        let params = json!({"sessionId": id, "modeId": "full-auto"});
        client.request(3, "session/set_mode", &params);
        assert_eq!(client.reply().await["result"], json!({}));
        while server.received().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn a_loaded_session_shows_its_history_and_goes_on_from_its_last_message() {
    let place = Place::new();
    let server = MockServer::start();
    let id = place.save(&place.project(), &server.url(), &talk());
    let conversation = format!("/public/v1/conversations/{CONVERSATION}");
    let found = MockResponse::json(200, &json!({"uuid": CONVERSATION}));
    server.expect_request(Expectation::get(&conversation).respond(found));
    let next = SseBuilder::new()
        .user_echo("u3", Some("a2"))
        .assistant_start("a3", "u3")
        .text("a3", "Дальше")
        .assistant_final("a3", "u3", "Дальше", &[], "stop", None);
    server.expect_request(
        Expectation::post(&messages_path())
            .json_body_contains(json!({"parent_uuid": "a2", "role": "user"}))
            .respond(MockResponse::sse(next.into_bytes())),
    );
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        client.initialize().await;
        client.load(2, &id);
        let reply = client.reply().await;
        assert_eq!(reply["id"], 2);
        // The saved mode is wider than that of a new session.
        assert_eq!(reply["result"]["modes"]["currentModeId"], "ask", "{reply}");

        let history = std::mem::take(&mut client.updates);
        let kinds: Vec<&Value> = history.iter().map(|u| &u["sessionUpdate"]).collect();
        let expected = [
            "user_message_chunk",
            "tool_call",
            "tool_call",
            "agent_message_chunk",
        ];
        assert_eq!(kinds, expected);
        assert_eq!(history[0]["content"]["text"], "вопрос");
        assert_eq!(history[1]["status"], "completed");
        let output = &history[1]["content"][0]["content"]["text"];
        assert_eq!(output, "```\nстрока\n```");
        assert_eq!(history[2]["status"], "failed");
        assert_eq!(history[3]["content"]["text"], "ответ\\x202e");

        client.prompt(3, &id);
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        assert!(client.shown().ends_with("Дальше"), "{}", client.shown());
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn a_session_with_a_torn_state_loads_and_warns_after_more_events() {
    let place = Place::new();
    let server = MockServer::start();
    let first = [
        Event::TurnStarted,
        user("первый"),
        answer("раз", Vec::new()),
    ];
    let id = place.save(&place.project(), &server.url(), &first);
    let path = place.journal(&id);
    let mut writer = JournalWriter::append(&path).unwrap();
    writer.event(&Event::TurnStarted).unwrap();
    writer.event(&user("второй")).unwrap();
    drop(writer);
    let mut raw = std::fs::read_to_string(&path).unwrap();
    raw.push_str(r#"{"type":"state","leaf_uuid":"a3"#);
    std::fs::write(&path, raw).unwrap();
    let torn = read_journal(&path).unwrap();
    assert!(torn.warnings.is_empty());
    assert_eq!(replay(&torn, &place.project(), MAX_HISTORY).len(), 3);

    let mut writer = JournalWriter::append(&path).unwrap();
    writer.event(&answer("два", Vec::new())).unwrap();
    drop(writer);
    let journal = read_journal(&path).unwrap();
    assert_eq!(journal.last_state.unwrap().leaf_uuid.as_deref(), Some("a2"));
    assert_eq!(journal.warnings.len(), 1);
    super::stopped::expect_check(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        client.initialize().await;
        client.load(2, &id);
        let reply = client.reply().await;
        assert!(reply["result"].is_object(), "{reply}");
        let history: Vec<_> = client
            .updates
            .iter()
            .map(|u| u["content"]["text"].as_str().unwrap())
            .collect();
        let note = "\n\n> Часть записей журнала не удалось прочитать. \
                    Модель может помнить меньше, чем показано в истории.";
        assert_eq!(history, ["первый", "раз", "второй", "два", note]);
        while server.received().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    server.verify();
}

#[test]
fn replay_shows_attachment_names_and_sizes_without_adding_them_to_input() {
    let place = Place::new();
    let question: Event = serde_json::from_value(json!({
        "type":"user_message", "text":"question", "attachments":[{
            "uuid":"00000000-0000-4000-8000-000000000b49",
            "filename":"chart.png", "size_bytes":12345, "kind":"image"
        }]
    }))
    .unwrap();
    let id = place.save(&place.project(), "https://example.invalid", &[question]);
    let journal = read_journal(&place.journal(&id)).unwrap();
    assert_eq!(journal.user_messages(), ["question"]);
    let updates = replay(&journal, &place.project(), MAX_HISTORY);
    let displayed = updates[0].to_string();
    assert!(displayed.contains("chart.png") && displayed.contains("12345"));
}

#[test]
fn rejecting_an_unstarted_call_with_a_reused_id_keeps_the_earlier_result() {
    let place = Place::new();
    let mut events = talk();
    let repeated = ToolCallInfo {
        id: "c1".into(),
        name: "read_file".into(),
        arguments: json!({"path": "b.txt"}).to_string(),
    };
    events.push(answer("", vec![repeated]));
    let rejected = Event::ToolCallFinished {
        call_id: "c1".into(),
        status: CallStatus::Rejected,
        output_preview: String::new(),
        missing: false,
    };
    let mut view = View::new(place.project());
    for event in &events {
        view.update(event);
    }
    assert_eq!(view.update(&rejected), None);

    events.push(rejected);
    let id = place.save(&place.project(), "https://example.invalid", &events);
    let journal = read_journal(&place.journal(&id)).unwrap();
    let history = replay(&journal, &place.project(), MAX_HISTORY);
    assert_eq!(history[1]["toolCallId"], "c1");
    assert_eq!(history[1]["status"], "completed");
    let output = &history[1]["content"][0]["content"]["text"];
    assert_eq!(output, "```\nстрока\n```");
}

#[tokio::test]
async fn a_session_that_cannot_be_loaded_is_a_clear_error() {
    const BASE: &str = "https://example.invalid";
    let place = Place::new();
    let project = place.project();
    let elsewhere = place.save(&place.root(), BASE, &talk());
    let other_server = place.save(&project, "https://example.org", &talk());
    let used = place.save(&project, BASE, &talk());
    let _lock = SessionLock::acquire(&place.journal(&used)).unwrap();
    let damaged = place.save(&project, BASE, &talk());
    std::fs::write(place.journal(&damaged), "не журнал\n").unwrap();
    connect(&place, place.load(BASE), async |mut client| {
        client.initialize().await;
        for (id, code, says) in [
            (elsewhere.as_str(), rpc::NOT_FOUND, text::NO_PAST_SESSION),
            (UNKNOWN, rpc::NOT_FOUND, text::NO_PAST_SESSION),
            ("../x", rpc::NOT_FOUND, text::NO_PAST_SESSION),
            (
                other_server.as_str(),
                rpc::INTERNAL_ERROR,
                "https://example.org",
            ),
            (used.as_str(), rpc::INTERNAL_ERROR, "сессия уже открыта"),
            (damaged.as_str(), rpc::INTERNAL_ERROR, damaged.as_str()),
        ] {
            client.load(5, id);
            let reply = client.reply().await;
            assert_eq!(reply["error"]["code"], code, "{reply}");
            let message = reply["error"]["message"].as_str().unwrap();
            assert!(message.contains(says), "{message}");
        }
        assert!(client.updates.is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_list_has_the_sessions_of_the_directory_with_a_message() {
    const BASE: &str = "https://example.invalid";
    let place = Place::new();
    let id = place.save(&place.project(), BASE, &talk());
    place.save(&place.project(), BASE, &[]);
    place.save(&place.root(), BASE, &talk());
    connect(&place, place.load(BASE), async |mut client| {
        client.initialize().await;
        let cwd = client.cwd.to_str().unwrap().to_owned();
        client.request(2, "session/list", &json!({"cwd": cwd}));
        let reply = client.reply().await;
        let sessions = reply["result"]["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "{reply}");
        assert_eq!(sessions[0]["sessionId"], id.as_str());
        assert_eq!(sessions[0]["cwd"], cwd.as_str());
        assert_eq!(sessions[0]["title"], "вопрос");
        assert!(sessions[0]["updatedAt"].is_string());
        client.request(3, "session/list", &json!({"cwd": cwd, "cursor": "x"}));
        assert_eq!(client.error(&json!(3)).await, rpc::INVALID_PARAMS);

        // Without a directory: those of all, each with its own.
        client.request(4, "session/list", &json!({}));
        let reply = client.reply().await;
        let sessions = reply["result"]["sessions"].as_array().unwrap();
        let mut dirs: Vec<&str> = sessions
            .iter()
            .map(|s| s["cwd"].as_str().unwrap())
            .collect();
        dirs.sort_unstable();
        assert_eq!(dirs, [place.root().to_str().unwrap(), cwd.as_str()]);
    })
    .await;
}

/// A copy of `--worktree` in use cannot be loaded, but its sessions are listed. Those of the
/// archive are not, though they can be opened by their id.
#[tokio::test]
async fn the_list_needs_no_free_directory_and_leaves_out_the_archive() {
    const BASE: &str = "https://example.invalid";
    let place = Place::new();
    let id = place.save(&place.project(), BASE, &talk());
    let archived = place.save(&place.project(), BASE, &talk());
    naparnik_core::session::archive(&place.journal(&archived)).unwrap();
    let load: Load =
        Arc::new(|_: &Path| -> anyhow::Result<Context> { anyhow::bail!("занята") });
    connect(&place, load, async |mut client| {
        client.initialize().await;
        client.request(2, "session/list", &json!({"cwd": client.cwd.clone()}));
        let reply = client.reply().await;
        let sessions = reply["result"]["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "{reply}");
        assert_eq!(sessions[0]["sessionId"], id.as_str());
    })
    .await;
    connect(&place, place.load(BASE), async |mut client| {
        client.initialize().await;
        client.load(2, &archived);
        let reply = client.reply().await;
        assert!(reply["result"].is_object(), "{reply}");
    })
    .await;
}

#[test]
fn a_long_history_loses_its_beginning_and_says_so() {
    let place = Place::new();
    let events = [
        user("первый"),
        answer("раз", Vec::new()),
        user("второй"),
        answer("два", Vec::new()),
    ];
    let id = place.save(&place.project(), "https://example.invalid", &events);
    let path = place.journal(&id);
    let shown = |limit: usize| -> Vec<String> {
        let journal = read_journal(&path).unwrap();
        let updates = replay(&journal, &place.project(), limit);
        let text = |u: &Value| u["content"]["text"].as_str().unwrap().to_owned();
        updates.iter().map(text).collect()
    };
    let all = shown(MAX_HISTORY);
    assert_eq!(all, ["первый", "раз", "второй", "два"]);
    let size = |updates: &[Value]| -> usize { updates.iter().map(|u| u.to_string().len()).sum() };
    let journal = read_journal(&path).unwrap();
    let updates = replay(&journal, &place.project(), MAX_HISTORY);
    let cut = format!("> {}", text::HISTORY_CUT);
    // "раз" fits too, but the history begins with a message of the user.
    let last = [cut.as_str(), "второй", "два"];
    assert_eq!(shown(size(&updates[1..])), last);
    assert_eq!(shown(size(&updates[3..])), [cut.as_str(), "два"]);
    // Not even the last one fits: its end is shown.
    assert_eq!(shown(7), [cut.as_str(), "а"]);

    let mut writer = JournalWriter::append(&path).unwrap();
    writer.op(&Op::NewConversation).unwrap();
    let new = format!("> {}", text::NEW_CONVERSATION);
    assert_eq!(shown(MAX_HISTORY).last(), Some(&new));
}

/// The text of a file is long, the question about it is short.
#[test]
fn a_history_names_an_attached_file_and_keeps_the_question() {
    let place = Place::new();
    let garden = naparnik_core::attached_file("/p/garden.txt", &"3 груши\n".repeat(100));
    let other = naparnik_core::attached_file("https://example.com/", "x");
    let events = [
        user(&format!("{garden} Сколько груш в файле?")),
        user(&format!("Сравни {garden} и {other}")),
    ];
    let id = place.save(&place.project(), "https://example.invalid", &events);
    let journal = read_journal(&place.journal(&id)).unwrap();
    let updates = replay(&journal, &place.project(), MAX_HISTORY);
    let text = |u: &Value| u["content"]["text"].as_str().unwrap().to_owned();
    let shown: Vec<String> = updates.iter().map(text).collect();
    assert_eq!(
        shown,
        [
            "[вложение garden.txt] Сколько груш в файле?",
            "Сравни [вложение garden.txt] и [вложение https://example.com/]",
        ]
    );
    // The list of sessions names it by the same words.
    let listed = list(&place.data(), None);
    let title = &listed["sessions"][0]["title"];
    assert_eq!(title, "[вложение garden.txt] Сколько груш в файле?");
}

/// The list reads only the beginning of a journal, and the first message does not fit there.
#[test]
fn the_list_has_a_session_with_a_very_long_first_message() {
    const BASE: &str = "https://example.invalid";
    let file = naparnik_core::attached_file("/p/garden.txt", &"3 груши\n".repeat(30_000));
    let text = format!("{file} Сколько груш?");
    let place = Place::new();
    let id = place.save(&place.project(), BASE, &[]);
    let mut writer = JournalWriter::append(&place.journal(&id)).unwrap();
    writer.op(&Op::UserInput { text: text.clone() }).unwrap();
    writer.event(&Event::TurnStarted).unwrap();
    writer.event(&user(&text)).unwrap();
    drop(writer);
    let listed = list(&place.data(), None);
    let title = &listed["sessions"][0]["title"];
    assert_eq!(title, "[вложение garden.txt] Сколько груш?");

    // As an earlier version wrote it: nothing in front of the message.
    let place = Place::new();
    let id = place.save(&place.project(), BASE, &[]);
    let path = place.journal(&id);
    let op = serde_json::to_string(&Op::UserInput { text: text.clone() }).unwrap();
    let op = format!(r#"{{"ts":"2026-12-18T10:20:30.045Z","op":{op}}}"#);
    let journal = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{journal}{op}\n")).unwrap();
    let mut writer = JournalWriter::append(&path).unwrap();
    writer.event(&Event::TurnStarted).unwrap();
    writer.event(&user(&text)).unwrap();
    drop(writer);
    let listed = list(&place.data(), None);
    let title = &listed["sessions"][0]["title"];
    assert_eq!(title, crate::text::SESSION_LONG_START);
}

/// The mark of the schema of `exec --output-schema` inside a file does not cut the message there.
#[test]
fn a_file_with_the_schema_mark_is_still_named_only() {
    let named = "[вложение garden.txt] Сколько груш?";
    // The second file ends with the line of the mark: its line break begins the closing mark.
    for text in [
        "3 груши\n\n[naparnik output schema]\n5 слив",
        "3 груши\n\n[naparnik output schema]",
    ] {
        let place = Place::new();
        let file = naparnik_core::attached_file("/p/garden.txt", text);
        let events = [user(&format!("{file} Сколько груш?"))];
        let id = place.save(&place.project(), "https://example.invalid", &events);
        let journal = read_journal(&place.journal(&id)).unwrap();
        let updates = replay(&journal, &place.project(), MAX_HISTORY);
        assert_eq!(updates[0]["content"]["text"], named, "{text:?}");
        let listed = list(&place.data(), None);
        assert_eq!(listed["sessions"][0]["title"], named, "{text:?}");
    }
}

#[tokio::test]
async fn a_history_shows_the_typed_command_and_nothing_rewound() {
    const BASE: &str = "https://example.invalid";
    let place = Place::new();
    let Some(Command::Prompt(review)) = slash::parse("/review main") else {
        panic!("not a command with an instruction");
    };
    let skill = "инструкция навыка ".repeat(100);
    let events = [
        user(&review),
        user(&skill),
        answer("раз", Vec::new()),
        user("лишний"),
        answer("два", Vec::new()),
    ];
    let id = place.save(&place.project(), BASE, &events);
    let back = rewind::Request {
        message: 2,
        to: Some(rewind::Place {
            conversation: CONVERSATION.into(),
            parent: Some("a1".into()),
            preamble: false,
        }),
        files: Vec::new(),
    };
    let mut writer = JournalWriter::append(&place.journal(&id)).unwrap();
    writer.op(&Op::Rewind(Box::new(back))).unwrap();
    drop(writer);
    connect(&place, place.load(BASE), async |mut client| {
        client.initialize().await;
        client.load(2, &id);
        let reply = client.reply().await;
        assert!(reply["result"].is_object(), "{reply}");
        let text = |u: &Value| u["content"]["text"].as_str().unwrap().to_owned();
        let history: Vec<String> = client.updates.iter().map(text).collect();
        assert_eq!(history.len(), 3, "{history:?}");
        assert_eq!(history[0], "/review main");
        assert!(history[1].starts_with("инструкция навыка"));
        assert!(history[1].ends_with("..."), "{}", history[1]);
        assert_eq!(history[1].chars().count(), 200);
        assert_eq!(history[2], "раз");
    })
    .await;
}

/// The check of the conversation takes as long as the test: only the cancel ends it.
#[tokio::test]
async fn a_prompt_cancelled_while_the_session_starts_is_not_sent() {
    let place = Place::new();
    let server = MockServer::start();
    let id = place.save(&place.project(), &server.url(), &talk());
    let conversation = format!("/public/v1/conversations/{CONVERSATION}");
    let found = MockResponse::json(200, &json!({"uuid": CONVERSATION})).delay(WAIT);
    server.expect_any_order(Expectation::get(&conversation).respond(found));
    let next = SseBuilder::answer("u3", "a3", "Дальше");
    server.expect_request(
        Expectation::post(&messages_path())
            .json_body_contains(json!({"parent_uuid": "a2", "role": "user"}))
            .respond(MockResponse::sse(next.into_bytes())),
    );
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        client.initialize().await;
        client.load(2, &id);
        client.reply().await;
        while server.received().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        client.say(3, &id, "отменённый");
        client.cancel(&id);
        let reply = client.reply().await;
        assert_eq!(reply["id"], 3);
        assert_eq!(reply["result"]["stopReason"], "cancelled", "{reply}");
        client.say(4, &id, "второй");
        let reply = client.reply().await;
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");
    })
    .await;
    server.verify();
    let received = server.received();
    let sent = received.iter().find(|r| r.path == messages_path()).unwrap();
    let body = sent.json().to_string();
    assert!(body.contains("второй"), "{body}");
    assert!(!body.contains("отменённый"), "{body}");
}

#[tokio::test]
async fn a_compact_right_after_the_load_ends_with_its_own_result() {
    let place = Place::new();
    let server = MockServer::start();
    let id = place.save(&place.project(), &server.url(), &talk());
    let conversation = format!("/public/v1/conversations/{CONVERSATION}");
    // The start warns that the conversation could not be checked.
    let failed = MockResponse::api_error(400, "bad_request", json!("сбой"));
    server.expect_request(Expectation::get(&conversation).respond(failed));
    let limited = json!({"result": {"status": "compact_limited"}});
    server.expect_request(
        Expectation::post(&format!("{conversation}/compact"))
            .respond(MockResponse::json(200, &limited)),
    );
    connect(&place, place.load(&server.url()), async |mut client| {
        client.initialize().await;
        client.load(2, &id);
        client.reply().await;
        client.updates.clear();
        client.say(3, &id, "/compact");
        let reply = client.reply().await;
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");
        let shown = client.shown();
        assert!(shown.contains("compact_limited"), "{shown}");
        // Nothing is left for the next prompt.
        client.updates.clear();
        client.say(4, &id, "/tools");
        client.reply().await;
        let shown = client.shown();
        assert!(!shown.contains(crate::text::WARNING), "{shown}");
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn a_closed_session_can_be_loaded_again_at_once() {
    const BASE: &str = "https://example.invalid";
    let place = Place::new();
    let id = place.save(&place.project(), BASE, &talk());
    connect(&place, place.load(BASE), async |mut client| {
        client.initialize().await;
        for _ in 0..2 {
            client.load(2, &id);
            let reply = client.reply().await;
            assert!(reply["result"].is_object(), "{reply}");
            client.request(3, "session/close", &json!({"sessionId": id}));
            assert_eq!(client.reply().await["result"], json!({}));
        }
    })
    .await;
}
