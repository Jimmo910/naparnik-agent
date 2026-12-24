//! A stopped or cut answer, a plan that was left and late reasoning: what the client is shown, at
//! once and when the session is loaded again.

#![cfg(test)]

use naparnik_core::session::{journal_path, read_journal};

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
fn expect_check(server: &MockServer) {
    let conversation = format!("/public/v1/conversations/{CONVERSATION}");
    let found = MockResponse::json(200, &json!({"uuid": CONVERSATION}));
    server.expect_request(Expectation::get(&conversation).respond(found));
}

fn text_of(update: &Value) -> &str {
    update["content"]["text"].as_str().unwrap_or_default()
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
        assert_eq!(history.len(), 2, "{history:?}");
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
