//! A stopped or cut answer, a plan that was left and late reasoning: what the client is shown, at
//! once and when the session is loaded again.

#![cfg(test)]

use naparnik_core::protocol::{CallStatus, Event, Op, ToolKind};
use naparnik_core::rewind;
use naparnik_core::session::{
    Journal, JournalSink as _, JournalWriter, SessionMeta, StoppedAt, journal_path, read_journal,
};
use naparnik_core::user_question::UserQuestion;

use super::super::sessions::{MAX_HISTORY, replay};
use super::*;

impl Client {
    /// Closes the session and loads it again: the updates of its history. The engine asks for the
    /// conversation after the reply to the load, and a client that leaves gives that up: this waits
    /// until the server has got the request. It is expected only from here on, so that an earlier
    /// one fails the test.
    async fn reopened(&mut self, server: &MockServer, session: &str) -> Vec<Value> {
        expect_check(server);
        let before = server.received().len();
        self.request(20, "session/close", &json!({"sessionId": session}));
        assert_eq!(self.reply().await["result"], json!({}));
        self.updates.clear();
        let cwd = self.cwd.to_str().unwrap();
        let params = json!({"cwd": cwd, "mcpServers": [], "sessionId": session});
        self.request(21, "session/load", &params);
        let reply = self.reply().await;
        assert!(reply["result"].is_object(), "{reply}");
        while server.received().len() == before {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        std::mem::take(&mut self.updates)
    }
}

/// The session is checked when it is loaded.
pub(super) fn expect_check(server: &MockServer) {
    let conversation = format!("/public/v1/conversations/{CONVERSATION}");
    let found = MockResponse::json(200, &json!({"uuid": CONVERSATION}));
    server.expect_request(Expectation::get(&conversation).respond(found));
}

fn text_of(update: &Value) -> &str {
    update["content"]["text"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn a_large_edit_shows_only_complete_diffs_live_and_in_history() {
    let place = Place::new();
    let server = MockServer::start();
    let file = format!("{}\n", "a".repeat(40)).repeat(100);
    let args = json!({"path": "new.txt", "content": file}).to_string();
    let calls = [("c1", "write_file", args.as_str())];
    let first = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &calls, "tool_calls", None);
    expect_message(&server, MockResponse::sse(first.into_bytes()));
    let next = SseBuilder::new()
        .tool_message("t1", "a1", "c1", "write_file", "ok", Some("..."))
        .assistant_start("a2", "t1")
        .assistant_final("a2", "t1", "Готово.", &[], "stop", None);
    server.expect_request(
        Expectation::post(&messages_path()).respond(MockResponse::sse(next.into_bytes())),
    );
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.prompt(3, &session);
        let request = client.reply().await;
        let preview = &request["params"]["toolCall"]["content"][1];
        assert_eq!(preview["newText"], file);
        client.choose(&request, "allow_once");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        let done = client.updates("tool_call_update").pop().unwrap().clone();
        assert_eq!(done["status"], "completed");
        let saved = std::fs::read_to_string(client.cwd.join("new.txt")).unwrap();
        assert_eq!(saved, file);
        let history = client.reopened(&server, &session).await;
        let call = history.iter().find(|u| u["toolCallId"] == "c1").unwrap();
        for update in [&done, call] {
            let blocks = update["content"].as_array().unwrap();
            if let Some(diff) = blocks.iter().find(|b| b["type"] == "diff") {
                assert_eq!(diff["newText"], saved);
            } else {
                assert_eq!(text_of(&blocks[0]), "Сравнение показано не полностью.");
                assert!(text_of(&blocks[1]).contains("@@"));
            }
        }
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn a_stopped_answer_stays_in_the_history_and_the_next_message_has_no_warning() {
    let place = Place::new();
    let server = MockServer::start();
    let release = Arc::new(Notify::new());
    expect_message(&server, paused_answer(&release));
    // The service names both messages by the first 8 characters of their uuids.
    let moved = json!({"reanchored": true, "anchor": "00000011", "branch_tail": "00000012"});
    let next = SseBuilder::new()
        .diagnostics(moved)
        .user_echo("u2", Some(PAUSED_ANSWER))
        .assistant_start("a2", "u2")
        .text("a2", "5")
        .assistant_final("a2", "u2", "5", &[], "stop", None);
    server.expect_request(
        Expectation::post(&messages_path())
            .json_body_contains(json!({"parent_uuid": PAUSED_USER, "role": "user"}))
            .respond(MockResponse::sse(next.into_bytes())),
    );
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.say(3, &session, "рассказ");
        while !client.shown().contains("Начал") {
            let message = client.next().await;
            client.updates.push(message["params"]["update"].clone());
        }
        client.cancel(&session);
        assert_eq!(client.reply().await["result"]["stopReason"], "cancelled");
        release.notify_one();
        // The terminal shows the same journal when it goes on with the session.
        let journal = journal_path(&place.data(), &session).unwrap();
        let recap = crate::history::recap_text(&read_journal(&journal).unwrap());
        assert!(recap.ends_with("Напарник: Начал (прервано)\n"), "{recap}");

        client.updates.clear();
        client.say(4, &session, "2+3");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        assert_eq!(client.shown(), "5");

        let history = client.reopened(&server, &session).await;
        let texts: Vec<&str> = history.iter().map(text_of).collect();
        assert_eq!(texts, ["рассказ", "Начал", "\n\n> Прервано.", "2+3", "5"]);
    })
    .await;
    server.verify();
}

/// The turn of a cut answer ends with an error: the note does not wait for an interrupted one.
#[tokio::test]
async fn an_answer_cut_by_the_network_has_one_note_in_the_history() {
    let place = Place::new();
    let server = MockServer::start();
    let begun = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Начал");
    let cut = MockResponse::sse_chunks(vec![begun.into_bytes()], Duration::ZERO);
    expect_message(&server, cut.abort_after_body());
    // The look after the cut finds the message and no answer to it.
    let kept = json!({"uuid": CONVERSATION, "messages": [
        {"uuid": "u1", "parent_uuid": null, "role": "user", "content": "рассказ"},
    ]});
    let conversation = format!("/public/v1/conversations/{CONVERSATION}");
    let found = MockResponse::json(200, &kept);
    server.expect_request(Expectation::get(&conversation).respond(found));
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.say(3, &session, "рассказ");
        let reply = client.reply().await;
        assert!(reply["error"].is_object(), "{reply}");

        let history = client.reopened(&server, &session).await;
        let texts: Vec<&str> = history.iter().map(text_of).collect();
        assert_eq!(texts, ["рассказ", "Начал", "\n\n> Прервано."]);
    })
    .await;
    server.verify();
}

/// The first words of the answer to the first message.
fn first_words() -> SseBuilder {
    SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Начал")
}

/// The answer is taken from the saved conversation: the history has it whole, with one note that it
/// may not be.
#[tokio::test]
async fn an_answer_taken_after_a_cut_has_one_note_in_the_history() {
    let place = Place::new();
    let server = MockServer::start();
    let begun = first_words().into_bytes();
    let cut = MockResponse::sse_chunks(vec![begun], Duration::ZERO);
    expect_message(&server, cut.abort_after_body());
    let answer = json!({"content": "Начало и конец."});
    let kept = json!({"uuid": CONVERSATION, "messages": [
        {"uuid": "u1", "parent_uuid": null, "role": "user", "content": "рассказ"},
        {"uuid": "a1", "parent_uuid": "u1", "role": "assistant", "content": answer},
    ]});
    let conversation = format!("/public/v1/conversations/{CONVERSATION}");
    let found = MockResponse::json(200, &kept);
    server.expect_request(Expectation::get(&conversation).respond(found));
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.say(3, &session, "рассказ");
        let reply = client.reply().await;
        assert!(reply["error"].is_object(), "{reply}");
        let live = client.shown();
        assert!(live.contains("Начало и конец."), "{live}");

        let history = client.reopened(&server, &session).await;
        let texts: Vec<&str> = history.iter().map(text_of).collect();
        let note = "\n\n> Связь оборвалась, ответ может быть неполным.";
        assert_eq!(texts, ["рассказ", "Начало и конец.", note]);
    })
    .await;
    server.verify();
}

/// An error of the service in the middle of the answer: nothing is asked of it, and the history has
/// what was shown with the note.
#[tokio::test]
async fn an_answer_that_ended_with_an_error_has_one_note_in_the_history() {
    let place = Place::new();
    let server = MockServer::start();
    let failed = first_words().error("llm", "модель недоступна");
    expect_message(&server, MockResponse::sse(failed.into_bytes()));
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.say(3, &session, "рассказ");
        let reply = client.reply().await;
        assert!(reply["error"].is_object(), "{reply}");

        let history = client.reopened(&server, &session).await;
        let texts: Vec<&str> = history.iter().map(text_of).collect();
        assert_eq!(texts, ["рассказ", "Начал", STOPPED]);
    })
    .await;
    server.verify();
}

/// A session written record by record.
struct Written {
    place: Place,
    journal: JournalWriter,
}

impl Written {
    fn new() -> Self {
        let place = Place::new();
        let (cwd, base) = (place.project(), "https://example.invalid".to_owned());
        let meta = SessionMeta::new(cwd.clone(), cwd, base);
        let journal = JournalWriter::create(&place.data(), &meta).unwrap();
        Self { place, journal }
    }

    fn event(&mut self, event: &Event) {
        self.journal.event(event).unwrap();
    }

    fn turn(&mut self, message: &str) {
        self.event(&Event::TurnStarted);
        self.event(&Event::UserMessage {
            text: message.into(),
        });
    }

    fn cut(&mut self, text: &str) {
        let place = StoppedAt::default();
        self.journal.cut_answer(text, &place).unwrap();
    }

    fn network_error(&mut self) {
        self.event(&Event::Error {
            kind: naparnik_api::ErrorKind::Network,
            message: "сбой".into(),
        });
    }

    fn read(&self) -> Journal {
        read_journal(self.journal.path().unwrap()).unwrap()
    }

    fn texts(&self) -> Vec<String> {
        let updates = replay(&self.read(), &self.place.project(), MAX_HISTORY);
        updates.iter().map(|u| text_of(u).to_owned()).collect()
    }
}

const STOPPED: &str = "\n\n> Прервано.";

#[test]
fn every_cut_turn_has_its_note_wherever_its_record_stands() {
    let mut session = Written::new();
    session.turn("раз");
    session.cut("Нача");
    // The last record of the journal.
    let first = ["раз", "Нача", STOPPED];
    assert_eq!(session.texts(), first);
    session.network_error();
    session.turn("два");
    // Nothing of the answer was shown: the record alone gives the note.
    session.cut("");
    let both = ["раз", "Нача", STOPPED, "два", STOPPED];
    assert_eq!(session.texts(), both);
    session.event(&Event::TurnInterrupted);
    assert_eq!(session.texts(), both);

    let back = rewind::Request {
        message: 1,
        to: Some(rewind::Place {
            conversation: CONVERSATION.into(),
            parent: None,
            preamble: false,
        }),
        files: Vec::new(),
    };
    session.journal.op(&Op::Rewind(Box::new(back))).unwrap();
    assert_eq!(session.texts(), first);
}

#[test]
fn a_refused_plan_has_no_note() {
    let mut session = Written::new();
    session.turn("план");
    session.event(&Event::ToolCallStarted {
        call_id: "c1".into(),
        name: "present_plan".into(),
        summary: String::new(),
        kind: ToolKind::Client,
    });
    let plan = "1. Шаг".to_owned();
    session.event(&Event::Question {
        request_id: 1,
        call_id: Some("c1".into()),
        question: UserQuestion::Plan { plan },
    });
    session.event(&Event::ToolCallFinished {
        call_id: "c1".into(),
        status: CallStatus::Rejected,
        output_preview: "План не утверждён".into(),
        missing: false,
    });
    session.event(&Event::TurnInterrupted);
    // The message and the call.
    assert_eq!(session.texts(), ["план", ""]);
}

/// Taken from the saved conversation after a cut: the terminal says the same when it goes on.
#[test]
fn an_answer_that_may_be_cut_has_a_note_of_its_own() {
    let mut session = Written::new();
    session.turn("раз");
    session.event(&Event::AssistantMessage {
        uuid: "a1".into(),
        text: "Ответ".into(),
        tool_calls: Vec::new(),
        perhaps_cut: true,
    });
    session.network_error();
    let note = "\n\n> Связь оборвалась, ответ может быть неполным.";
    assert_eq!(session.texts(), ["раз", "Ответ", note]);
    let recap = crate::history::recap_text(&session.read());
    assert!(
        recap.ends_with("Напарник: Ответ (может быть неполным)\n"),
        "{recap}"
    );
}

#[tokio::test]
async fn late_reasoning_does_not_split_the_answer() {
    let place = Place::new();
    let server = MockServer::start();
    let answer = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .reasoning("a1", "думаю")
        .text("a1", "за ок")
        .reasoning("a1", "ещё думаю")
        .text("a1", "олицей")
        .assistant_final("a1", "u1", "за околицей", &[], "stop", None);
    expect_message(&server, MockResponse::sse(answer.into_bytes()));
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.updates.clear();
        client.prompt(3, &session);
        client.reply().await;
        let chunks: Vec<&str> = client
            .updates
            .iter()
            .map(text_of)
            .filter(|text| !text.is_empty())
            .skip_while(|text| *text != "думаю")
            .collect();
        assert_eq!(chunks, ["думаю", "за ок", "олицей"]);
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn a_plan_that_was_left_is_shown_whole_and_not_as_interrupted() {
    const PLAN: &str = "1. Открыть note.txt\n2. Заменить слово";
    let place = Place::new();
    let server = MockServer::start();
    let arguments = json!({"plan": PLAN}).to_string();
    let calls = [("c1", "present_plan", arguments.as_str())];
    let asked = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &calls, "tool_calls", None);
    expect_message(&server, MockResponse::sse(asked.into_bytes()));
    let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "present_plan", "rejected", None);
    server.expect_request(
        Expectation::post(&messages_path())
            .json_body_contains(json!({"parent_uuid": "a1", "role": "tool"}))
            .respond(MockResponse::sse(echo.into_bytes())),
    );
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        let mode = json!({"sessionId": session, "modeId": "plan"});
        client.request(3, "session/set_mode", &mode);
        client.reply().await;
        client.prompt(4, &session);
        let request = client.reply().await;
        assert_eq!(request["method"], "session/request_permission", "{request}");
        let options = request["params"]["options"].as_array().unwrap();
        for option in options {
            let name = option["name"].as_str().unwrap();
            assert!(name.starts_with(char::is_uppercase), "{name}");
        }
        client.choose(&request, "reject_once");
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        let done = client.updates("tool_call_update").pop().unwrap().clone();

        let history = client.reopened(&server, &session).await;
        assert_eq!(history.len(), 3, "{history:?}");
        assert_eq!(history[2]["sessionUpdate"], "agent_message_chunk");
        assert_eq!(
            text_of(&history[2]),
            format!("\n\n> {}", text::RESUMED_PLAN)
        );
        assert_eq!(history[1]["title"], "План от модели");
        for call in [&done, &history[1]] {
            assert_eq!(call["status"], "failed");
            assert_eq!(text_of(&call["content"][0]), PLAN, "{call}");
            let result = text_of(&call["content"][1]);
            assert!(result.contains("План не утверждён"), "{call}");
        }
    })
    .await;
    server.verify();
}
