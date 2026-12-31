//! `Client` against the scripted mock server: every endpoint, the message stream, errors, retries.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use naparnik_api::{
    ApiError, ApiKey, Client, ClientBuilder, CompactStatus, ConversationParams, ErrorKind,
    EventStream, OutgoingMessage, StreamEvent, TimeoutKind, ToolContent, ToolStatus,
};
use naparnik_testkit::fixtures::{steer, typo_fix};
use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder, split_every};
use serde_json::json;

#[path = "client/attachments.rs"]
mod attachments;

const FAKE_KEY: &str = "test-key-6d1f0c";
const C: &str = "00000000-0000-4000-8000-000000000a01";

type Sleeps = Arc<Mutex<Vec<Duration>>>;

fn builder(server: &MockServer) -> (ClientBuilder, Sleeps) {
    let sleeps: Sleeps = Arc::default();
    let recorded = Arc::clone(&sleeps);
    let builder = ClientBuilder::new(ApiKey::parse(FAKE_KEY).unwrap())
        .base_url(server.url())
        .sleep_fn(Arc::new(move |d| {
            recorded.lock().unwrap().push(d);
            Box::pin(async {})
        }));
    (builder, sleeps)
}

fn client(server: &MockServer) -> (Client, Sleeps) {
    let (b, sleeps) = builder(server);
    (b.build().unwrap(), sleeps)
}

/// Waits (up to 5 s) until the server has received `n` requests, then checks it is exactly `n`.
fn wait_for_requests(server: &MockServer, n: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while server.received().len() < n && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(server.received().len(), n);
}

fn path(rest: &str) -> String {
    format!("/public/v1{rest}")
}

async fn collect(stream: EventStream) -> Vec<Result<StreamEvent, ApiError>> {
    stream.collect().await
}

// ---------- endpoints ----------

#[tokio::test]
async fn create_conversation() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&path("/conversations"))
            .json_body(json!({"ui_language": "ru", "programming_language": "1c",
                              "script_language": "ru", "title": null}))
            .respond(MockResponse::json(
                200,
                &json!({"uuid": C, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
            )),
    );
    let (client, _) = client(&server);
    let created = client
        .create_conversation(&ConversationParams::default())
        .await
        .unwrap();
    assert_eq!(created.uuid, C);
    assert_eq!(
        created.create_time.as_deref(),
        Some("2026-12-17T15:43:28.664486+00:00")
    );
    server.verify();
    let req = &server.received()[0];
    assert_eq!(
        req.header("authorization"),
        Some(format!("Bearer {FAKE_KEY}").as_str())
    );
    assert_eq!(
        req.header("user-agent"),
        Some(format!("naparnik-agent/{}", naparnik_api::VERSION).as_str())
    );
    assert_eq!(req.header("content-type"), Some("application/json"));
}

#[tokio::test]
async fn list_conversations() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&path("/conversations?limit=10&offset=20")).respond(MockResponse::json(
            200,
            &json!({"conversations": [{"uuid": C, "skill_name": "public_api", "title": "Опечатки",
                    "create_time": "t1", "last_activity": "t2", "extra": 1}]}),
        )),
    );
    let (client, _) = client(&server);
    let list = client.list_conversations(10, 20).await.unwrap();
    assert_eq!(list.conversations.len(), 1);
    assert_eq!(list.conversations[0].title.as_deref(), Some("Опечатки"));
    assert_eq!(list.conversations[0].last_activity.as_deref(), Some("t2"));
    server.verify();
}

#[tokio::test]
async fn conversation_size_is_limited_even_without_content_length() {
    let server = MockServer::start();
    let mut chunks = vec![vec![b' '; 1024 * 1024]; 64];
    chunks.push(vec![b' ']);
    server.expect_request(
        Expectation::get(&path(&format!("/conversations/{C}")))
            .respond(MockResponse::sse_chunks(chunks, Duration::ZERO)),
    );
    let (client, sleeps) = client(&server);
    let err = client.get_conversation(C).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Decode);
    assert!(err.to_string().contains("диалог больше 64 МиБ"), "{err}");
    assert!(!err.to_string().contains("разобрать"), "{err}");
    assert!(sleeps.lock().unwrap().is_empty());
    server.verify();
}

#[tokio::test]
async fn conversation_size_checks_the_declared_length_and_preserves_http_errors() {
    let server = MockServer::start();
    let get = || Expectation::get(&path(&format!("/conversations/{C}")));
    let length = (64 * 1024 * 1024 + 1).to_string();
    let body = MockResponse::sse_chunks(vec![vec![b' ']], Duration::ZERO)
        .header("content-length", &length)
        .abort_after_body();
    server.expect_request(get().respond(body));
    let large = " ".repeat(64 * 1024 * 1024 + 1);
    server.expect_request(get().respond(MockResponse::text(403, &large)));
    drop(large);
    let (client, sleeps) = client(&server);
    let error = client.get_conversation(C).await.unwrap_err();
    assert!(
        error.to_string().contains("диалог больше 64 МиБ"),
        "{error}"
    );
    assert_eq!(
        client.get_conversation(C).await.unwrap_err().status(),
        Some(403)
    );
    assert!(sleeps.lock().unwrap().is_empty());
    server.verify();
}

#[tokio::test]
async fn a_saved_conversation_of_exactly_64_mib_is_read() {
    let server = MockServer::start();
    let mut body = serde_json::to_vec(&typo_fix::conversation()).unwrap();
    body.resize(64 * 1024 * 1024, b' ');
    server.expect_request(
        Expectation::get(&path(&format!("/conversations/{C}"))).respond(MockResponse::sse(body)),
    );
    let (client, _) = client(&server);
    assert_eq!(client.get_conversation(C).await.unwrap().uuid, C);
    server.verify();
}

#[tokio::test]
async fn get_conversation_parses_the_typo_fix_fixture() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&path(&format!("/conversations/{C}")))
            .empty_body()
            .respond(MockResponse::json(200, &typo_fix::conversation())),
    );
    let (client, _) = client(&server);
    let conv = client.get_conversation(C).await.unwrap();
    assert_eq!(conv.uuid, C);
    assert_eq!(conv.skill_name.as_deref(), Some("public_api"));
    assert_eq!(conv.messages.len(), 14);
    assert!(
        conv.messages[0]
            .user_text()
            .unwrap()
            .starts_with("[Инструкции среды]")
    );
    let last = conv.messages[13].structured().unwrap();
    assert!(last.content.unwrap().starts_with("Готово."));
    let edit = conv.messages[9].structured().unwrap();
    assert_eq!(
        edit.tool_calls.unwrap()[0]
            .function
            .as_ref()
            .unwrap()
            .name
            .as_deref(),
        Some("edit_file")
    );
    server.verify();
}

#[tokio::test]
async fn delete_conversation() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::delete(&path(&format!("/conversations/{C}")))
            .respond(MockResponse::empty(204)),
    );
    let (client, _) = client(&server);
    client.delete_conversation(C).await.unwrap();
    server.verify();
}

#[tokio::test]
async fn delete_requires_a_success_status() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::delete(&path(&format!("/conversations/{C}")))
            .respond(MockResponse::empty(300)),
    );
    let (client, _) = client(&server);
    let err = client.delete_conversation(C).await.unwrap_err();
    assert_eq!(err.status(), Some(300));
    server.verify();
}

#[tokio::test]
async fn delete_reports_the_redirect_without_following_it() {
    let server = MockServer::start();
    let other = "00000000-0000-4000-8000-000000000a02";
    let target = path(&format!("/conversations/{other}"));
    server
        .expect_request(
            Expectation::delete(&path(&format!("/conversations/{C}")))
                .respond(MockResponse::empty(302).header("Location", &target)),
        )
        .expect_request(Expectation::delete(&target).respond(MockResponse::empty(200)));
    let (client, _) = client(&server);
    let result = client.delete_conversation(C).await;
    let requests = server.received();
    let methods: Vec<_> = requests.iter().map(|r| r.method.as_str()).collect();
    assert_eq!(methods, ["DELETE"]);
    assert_eq!(result.unwrap_err().status(), Some(302));
    client.delete_conversation(other).await.unwrap();
    server.verify();
}

#[tokio::test]
async fn titles() {
    let server = MockServer::start();
    server
        .expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/title")))
                .empty_body()
                .respond(MockResponse::json(
                    200,
                    &json!({"title": "Исправление опечаток"}),
                )),
        )
        .expect_request(
            Expectation::put(&path(&format!("/conversations/{C}/title")))
                .json_body(json!({"title": "Новое"}))
                .respond(MockResponse::json(200, &json!({"title": "Новое"}))),
        )
        .expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/title"))).respond(
                MockResponse::api_error(424, "insufficient_context", json!("Not enough context")),
            ),
        );
    let (client, _) = client(&server);
    assert_eq!(
        client.generate_title(C).await.unwrap(),
        "Исправление опечаток"
    );
    client.set_title(C, "Новое").await.unwrap();
    let err = client.generate_title(C).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InsufficientContext);
    server.verify();
}

#[tokio::test]
async fn compact() {
    let server = MockServer::start();
    server
        .expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/compact")))
                .json_body(json!({"instruction": "кратко"}))
                .respond(MockResponse::json(
                    200,
                    &json!({"success": true, "result": {"status": "compact_limited"}}),
                )),
        )
        .expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/compact")))
                .json_body(json!({"instruction": ""}))
                .respond(MockResponse::json(
                    200,
                    &json!({"success": true, "result": {"status": "compact_finished"}}),
                )),
        )
        .expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/compact")))
                .respond(MockResponse::json(200, &json!({"success": false}))),
        );
    let (client, _) = client(&server);
    assert_eq!(
        client.compact(C, "кратко").await.unwrap(),
        CompactStatus::Limited
    );
    assert_eq!(
        client.compact(C, "").await.unwrap(),
        CompactStatus::Finished
    );
    assert!(matches!(
        client.compact(C, "").await,
        Err(ApiError::Decode { .. })
    ));
    server.verify();
}

#[tokio::test]
async fn context_tokens() {
    let server = MockServer::start();
    let endpoint = path(&format!("/conversations/{C}/context_tokens"));
    let message = "00000000-0000-4000-8000-000000000a02";
    let count = |n| {
        MockResponse::json(
            200,
            &json!({"token_count": n, "max_context_length": 384000}),
        )
    };
    server
        .expect_request(Expectation::get(&endpoint).respond(count(6313)))
        .expect_request(Expectation::get(&endpoint).respond(count(6313)))
        .expect_request(
            Expectation::get(&format!("{endpoint}?branch={message}")).respond(count(42)),
        )
        .expect_request(Expectation::get(&endpoint).respond(MockResponse::api_error(
            404,
            "resource_not_found",
            json!("No count"),
        )));
    let (client, _) = client(&server);
    let t = client.context_tokens(C, None).await.unwrap();
    assert_eq!((t.token_count, t.max_context_length), (6313, 384000));
    assert_eq!(client.context_tokens(C, Some("latest")).await.unwrap(), t);
    let branch = client.context_tokens(C, Some(message)).await.unwrap();
    assert_eq!(branch.token_count, 42);
    let err = client.context_tokens(C, None).await.unwrap_err();
    assert_eq!(err.status(), Some(404));
    server.verify();
}

#[tokio::test]
async fn budget() {
    let server = MockServer::start();
    server.expect_request(Expectation::get(&path("/budget")).respond(MockResponse::json(
        200,
        &json!({"limits": {"sliding_5h": {"used_percent": 0.16, "resets_at": "2026-12-17T20:43:00+00:00"},
                           "weekly": {"used_percent": 0.07, "resets_at": null}}}),
    )));
    let (client, _) = client(&server);
    let b = client.budget().await.unwrap();
    assert_eq!(b.limits.sliding_5h.as_ref().unwrap().used_percent, 0.16);
    assert_eq!(b.limits.weekly.as_ref().unwrap().resets_at, None);
    server.verify();
}

#[tokio::test]
async fn only_successful_reads_notify_the_observer_before_applying_defaults() {
    let server = MockServer::start();
    let body = json!({"limits":{"sliding_5h":{"used_percent":null},
                                "weekly":{"used_percent":0.0}}});
    server
        .expect_request(Expectation::get(&path("/budget")).respond(MockResponse::json(200, &body)));
    server.expect_request(
        Expectation::get(&path("/budget")).respond(MockResponse::json(
            200,
            &json!({"limits":{"weekly":{"used_percent":"bad"}}}),
        )),
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let (client, _) = client(&server);
    let client = client.on_budget(move |b| log.lock().unwrap().push(b.clone()));
    let normal = client.clone().budget().await.unwrap();
    assert_eq!(normal.limits.sliding_5h.unwrap().used_percent, 0.0);
    assert!(client.budget().await.is_err());
    let readings = seen.lock().unwrap();
    assert_eq!(readings.len(), 1);
    assert!(readings[0].limits.sliding_5h.is_none());
    assert_eq!(
        readings[0].limits.weekly.as_ref().unwrap().used_percent,
        0.0
    );
    server.verify();
}

// ---------- message stream ----------

#[tokio::test]
async fn send_user_message_streams_the_typo_fix_fixture_in_chunks() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .json_body(json!({"parent_uuid": null, "role": "user", "content": "Найди опечатку"}))
            .respond(MockResponse::sse_chunks(
                split_every(typo_fix::stream(1), 97),
                Duration::from_millis(2),
            )),
    );
    let (client, _) = client(&server);
    let stream = client
        .send_message(C, &OutgoingMessage::user(None, "Найди опечатку", vec![]))
        .await
        .unwrap();
    let events: Vec<StreamEvent> = collect(stream)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert!(
        matches!(&events[0], StreamEvent::Echo { uuid, .. } if uuid == "00000000-0000-4000-8000-000000000a02")
    );
    assert!(matches!(&events[1], StreamEvent::AssistantStarted { .. }));
    let StreamEvent::AssistantMessage(m) = events.last().unwrap() else {
        panic!("{events:?}")
    };
    assert_eq!(m.tool_calls[0].name, "list_dir");
    assert_eq!(m.tool_calls[0].arguments, "{\"path\": \".\"}");
    let req = &server.received()[0];
    assert_eq!(req.header("accept"), Some("text/event-stream"));
    server.verify();
}

/// Results stored without an answer: the stream has only their echo, the parent of what follows.
#[tokio::test]
async fn results_with_no_generate_give_only_the_echo() {
    let server = MockServer::start();
    let assistant = "00000000-0000-4000-8000-000000000b03";
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .json_body(
                json!({"parent_uuid": assistant, "role": "tool", "no_generate": true, "content": [
                {"tool_call_id": "chatcmpl-tool-0000000000000d01", "status": "ok", "content": "x"}]}),
            )
            .respond(MockResponse::sse(steer::STREAMS[1])),
    );
    let (client, _) = client(&server);
    let results = vec![ToolContent {
        tool_call_id: "chatcmpl-tool-0000000000000d01".into(),
        status: ToolStatus::Ok,
        content: Some("x".into()),
    }];
    let message = OutgoingMessage::tool_results(assistant, results).without_generation();
    let events = collect(client.send_message(C, &message).await.unwrap()).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert!(
        matches!(&events[0], Ok(StreamEvent::Echo { uuid, .. }) if uuid == "00000000-0000-4000-8000-000000000b04")
    );
    server.verify();
}

#[tokio::test]
async fn send_tool_results() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .json_body(json!({"parent_uuid": "a1", "role": "tool", "content": [
                {"tool_call_id": "c1", "status": "accepted", "content": null},
                {"tool_call_id": "c2", "status": "rejected", "content": "не сейчас"}]}))
            .respond(MockResponse::sse(
                SseBuilder::answer("e1", "a2", "Готово").into_bytes(),
            )),
    );
    let (client, _) = client(&server);
    let message = OutgoingMessage::tool_results(
        "a1",
        vec![
            ToolContent {
                tool_call_id: "c1".into(),
                status: ToolStatus::Accepted,
                content: None,
            },
            ToolContent {
                tool_call_id: "c2".into(),
                status: ToolStatus::Rejected,
                content: Some("не сейчас".into()),
            },
        ],
    );
    let events = collect(client.send_message(C, &message).await.unwrap()).await;
    assert!(events.iter().all(Result::is_ok));
    server.verify();
}

#[tokio::test]
async fn tool_results_are_sent_once_on_server_error_or_disconnect() {
    let server = MockServer::start();
    let post = || Expectation::post(&path(&format!("/conversations/{C}/messages")));
    server
        .expect_request(post().respond(MockResponse::text(503, "busy").abort_after_body()))
        .expect_request(post().respond(MockResponse::disconnect()));
    let (client, sleeps) = client(&server);
    let message = OutgoingMessage::tool_results(
        "a1",
        vec![ToolContent {
            tool_call_id: "chatcmpl-tool-0000000000000a01".into(),
            status: ToolStatus::Ok,
            content: Some("done".into()),
        }],
    );
    let err = client.send_message(C, &message).await.err().unwrap();
    assert_eq!(err.status(), Some(503));
    assert_eq!(server.received().len(), 1);
    let err = client.send_message(C, &message).await.err().unwrap();
    assert_eq!(err.kind(), ErrorKind::Network);
    assert!(sleeps.lock().unwrap().is_empty());
    server.verify();
}

#[tokio::test]
async fn error_packet_inside_the_stream_ends_it() {
    let err = stream_error("llm", "LLM недоступна").await;
    assert_eq!(err.kind(), ErrorKind::Server);
    assert_eq!(
        err,
        ApiError::Stream {
            error_type: Some("llm".into()),
            message: "LLM недоступна".into()
        }
    );
    let err = stream_error(FAKE_KEY, &format!("detail {FAKE_KEY}")).await;
    assert_eq!(
        err,
        ApiError::Stream {
            error_type: Some("***".into()),
            message: "detail ***".into()
        }
    );
}

async fn stream_error(error_type: &str, message: &str) -> ApiError {
    let server = MockServer::start();
    let body = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Нач")
        .error(error_type, message)
        .text("a1", "this must not be delivered")
        .build();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .respond(MockResponse::sse(body)),
    );
    let (client, _) = client(&server);
    let items = collect(
        client
            .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(items.len(), 4, "{items:?}");
    assert!(items[..3].iter().all(Result::is_ok));
    server.verify();
    items.into_iter().next_back().unwrap().unwrap_err()
}

#[tokio::test]
async fn empty_tool_calls_string_keeps_the_final_message() {
    let server = MockServer::start();
    let body = SseBuilder::new()
        .assistant_start("a1", "u1")
        .packet(&json!({
            "uuid": "a1", "role": "assistant", "finished": true,
            "content": {"content": "ok"}, "content_delta": {"tool_calls": ""},
            "details": {"finish_reason": "stop"}
        }))
        .build();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .respond(MockResponse::sse(body)),
    );
    let (client, _) = client(&server);
    let message = OutgoingMessage::user(None, "q", vec![]);
    let events = collect(client.send_message(C, &message).await.unwrap()).await;
    assert!(matches!(
        events.as_slice(),
        [Ok(StreamEvent::AssistantStarted { .. }), Ok(StreamEvent::AssistantMessage(m))]
            if m.text == "ok" && m.tool_calls.is_empty()
    ));
    server.verify();
}

#[tokio::test]
async fn a_bad_packet_does_not_end_the_stream() {
    let server = MockServer::start();
    let body = SseBuilder::new()
        .user_echo("u1", None)
        .raw("data: {not json}\n\n")
        .packet(&json!({"finished": FAKE_KEY}))
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "ok", &[], "stop", Some("ok"))
        .build();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .respond(MockResponse::sse(body)),
    );
    let (client, _) = client(&server);
    let items = collect(
        client
            .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        matches!(items[1], Err(ApiError::Decode { .. })),
        "{items:?}"
    );
    let err = items[2].as_ref().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Decode);
    assert!(!err.to_string().contains(FAKE_KEY));
    assert!(
        matches!(items.last(), Some(Ok(StreamEvent::AssistantMessage(_)))),
        "{items:?}"
    );
    server.verify();
}

#[tokio::test]
async fn broken_connection_ends_the_stream_with_a_network_error() {
    let server = MockServer::start();
    let body = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Нач")
        .into_bytes();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages"))).respond(
            MockResponse::sse_chunks(split_every(&body, 50), Duration::ZERO).abort_after_body(),
        ),
    );
    let (client, sleeps) = client(&server);
    let items = collect(
        client
            .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
            .await
            .unwrap(),
    )
    .await;
    let (last, rest) = items.split_last().unwrap();
    assert!(rest.iter().all(Result::is_ok), "{items:?}");
    assert!(
        rest.iter()
            .any(|e| matches!(e, Ok(StreamEvent::TextDelta { text, .. }) if text == "Нач"))
    );
    assert!(matches!(last, Err(ApiError::Network { .. })), "{last:?}");
    // The stream is not repeated.
    assert!(sleeps.lock().unwrap().is_empty());
    assert_eq!(server.received().len(), 1);
    server.verify();
}

#[tokio::test]
async fn clean_close_before_the_final_packet_is_an_error() {
    let server = MockServer::start();
    let body = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Нач")
        .build();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .respond(MockResponse::sse(body)),
    );
    let (client, _) = client(&server);
    let items = collect(
        client
            .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        matches!(items.last(), Some(Err(ApiError::Network { .. }))),
        "{items:?}"
    );
    server.verify();
}

/// A clean close without an answer of the model is the same cut: after the echo, after the progress
/// of a server tool and after its result. A request with `no_generate` waits for no answer, only for
/// a finished packet.
#[tokio::test]
async fn clean_close_without_an_answer_is_an_error() {
    let user = OutgoingMessage::user(None, "q", vec![]);
    let stored = user.clone().without_generation();
    let accepted = OutgoingMessage::tool_results(
        "a1",
        vec![ToolContent {
            tool_call_id: "c1".into(),
            status: ToolStatus::Accepted,
            content: None,
        }],
    );
    let progress = || SseBuilder::new().progress("c1", "mcp__x");
    let result = progress().tool_message("t1", "a1", "c1", "mcp__x", "ok", Some("{}"));
    let cases = [
        (&user, SseBuilder::new().user_echo("u1", None)),
        (&accepted, progress()),
        (&accepted, result),
        (&stored, SseBuilder::new()),
    ];
    for (message, body) in cases {
        let server = MockServer::start();
        server.expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/messages")))
                .respond(MockResponse::sse(body.build())),
        );
        let (client, _) = client(&server);
        let items = collect(client.send_message(C, message).await.unwrap()).await;
        assert!(
            matches!(items.last(), Some(Err(ApiError::Network { .. }))),
            "{items:?}"
        );
        server.verify();
    }
}

#[tokio::test]
async fn silent_stream_times_out() {
    let server = MockServer::start();
    let chunks = vec![
        SseBuilder::new().user_echo("u1", None).into_bytes(),
        SseBuilder::answer("u1", "a1", "late").into_bytes(),
    ];
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .respond(MockResponse::sse_chunks(chunks, Duration::from_secs(2))),
    );
    let (b, _) = builder(&server);
    let client = b
        .stream_idle_timeout(Duration::from_millis(100))
        .build()
        .unwrap();
    let items = collect(
        client
            .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(
        items[0],
        Err(ApiError::Timeout {
            kind: TimeoutKind::StreamIdle
        })
    );
    server.verify();
}

// ---------- HTTP errors ----------

#[tokio::test]
async fn http_error_before_the_stream_comes_from_the_call() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages"))).respond(
            MockResponse::api_error(402, "budget_exceeded", json!("Budget exceeded")),
        ),
    );
    let (client, sleeps) = client(&server);
    let err = client
        .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
        .await
        .err()
        .expect("the call itself fails");
    assert_eq!(err.kind(), ErrorKind::BudgetExceeded);
    assert_eq!(err.status(), Some(402));
    assert!(sleeps.lock().unwrap().is_empty());
    server.verify();
}

#[tokio::test]
async fn message_redirect_is_an_http_error_before_the_stream() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages")))
            .respond(MockResponse::empty(300)),
    );
    let (client, _) = client(&server);
    let message = OutgoingMessage::user(None, "q", vec![]);
    let err = client.send_message(C, &message).await.err().unwrap();
    assert_eq!(err.status(), Some(300));
    server.verify();
}

#[tokio::test]
async fn unauthorized_is_not_retried() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&path("/budget")).respond(MockResponse::api_error(
            401,
            "invalid_token",
            json!("Invalid token"),
        )),
    );
    let (client, sleeps) = client(&server);
    let err = client.budget().await.unwrap_err();
    assert_eq!(
        err,
        ApiError::Http {
            status: 401,
            error_type: Some("invalid_token".into()),
            message: "Invalid token".into(),
            retry_after: None,
        }
    );
    assert_eq!(err.kind(), ErrorKind::Unauthorized);
    assert!(!err.to_string().contains(FAKE_KEY));
    assert!(sleeps.lock().unwrap().is_empty());
    server.verify();
}

#[tokio::test]
async fn a_key_repeated_by_the_server_is_hidden() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&path("/budget")).respond(MockResponse::api_error(
            401,
            FAKE_KEY,
            json!(format!("Invalid token: {FAKE_KEY}")),
        )),
    );
    let (client, _) = client(&server);
    let err = client.budget().await.unwrap_err();
    assert_eq!(err.error_type(), Some("***"));
    let shown = err.to_string();
    assert!(!shown.contains(FAKE_KEY), "{shown}");
    assert!(shown.contains("Invalid token: ***"), "{shown}");
    server.verify();
}

#[tokio::test]
async fn plain_text_http_error_has_a_redacted_summary() {
    let server = MockServer::start();
    let prefix = "x".repeat(295);
    server.expect_request(
        Expectation::post(&path("/conversations"))
            .respond(MockResponse::text(502, &format!("{prefix}{FAKE_KEY} tail"))),
    );
    let (client, sleeps) = client(&server);
    let err = client
        .create_conversation(&ConversationParams::default())
        .await
        .unwrap_err();
    assert_eq!(
        err,
        ApiError::Http {
            status: 502,
            error_type: None,
            message: format!("{prefix}*** t…"),
            retry_after: None,
        }
    );
    assert!(sleeps.lock().unwrap().is_empty());
    server.verify();
}

#[tokio::test]
async fn budget_decode_error_uses_redacted_text() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&path("/budget")).respond(MockResponse::json(
            200,
            &json!({"limits": {"weekly": {"used_percent": FAKE_KEY}}}),
        )),
    );
    let (client, _) = client(&server);
    let err = client.budget().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Decode);
    assert!(!err.to_string().contains(FAKE_KEY));
    server.verify();
}

#[tokio::test]
async fn validation_error_list_is_readable() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/messages"))).respond(
            MockResponse::api_error(
                422,
                "validation",
                json!([{"type": "string_pattern_mismatch", "loc": ["body", "tools", 0, "name"],
                "msg": "String should match pattern '^[a-zA-Z0-9_-]+$'", "input": "выполнить"}]),
            ),
        ),
    );
    let (client, _) = client(&server);
    let err = client
        .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::Validation);
    let ApiError::Http { message, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(
        message,
        "body.tools.0.name: String should match pattern '^[a-zA-Z0-9_-]+$'"
    );
    server.verify();
}

#[tokio::test]
async fn rate_limit_is_retried_with_growing_pauses() {
    let server = MockServer::start();
    let limited =
        || MockResponse::api_error(429, "rate_limit_exceeded", json!("Too many requests"));
    server
        .expect_request(Expectation::get(&path("/budget")).respond(limited()))
        .expect_request(Expectation::get(&path("/budget")).respond(limited()))
        .expect_request(
            Expectation::get(&path("/budget"))
                .respond(MockResponse::json(200, &json!({"limits": {}}))),
        );
    let (client, sleeps) = client(&server);
    client.budget().await.unwrap();
    assert_eq!(
        *sleeps.lock().unwrap(),
        [Duration::from_secs(1), Duration::from_secs(2)]
    );
    server.verify();
}

#[tokio::test]
async fn rate_limit_gives_up_after_three_attempts_and_honours_retry_after() {
    let server = MockServer::start();
    let limited =
        || MockResponse::api_error(429, "rate_limit_exceeded", json!("Too many requests"));
    // The last answer asks for a longer wait than the pauses of the first two.
    for wait in ["5", "5", "300"] {
        server.expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/messages")))
                .respond(limited().header("Retry-After", wait)),
        );
    }
    let (client, sleeps) = client(&server);
    let err = client
        .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::RateLimited);
    // The wait of the last answer is data for the caller's own text, never part of the message:
    // events, journals and `exec --json` carry the message as it is.
    assert_eq!(err.retry_after(), Some(Duration::from_secs(300)));
    assert_eq!(
        err.to_string(),
        "ошибка сервера (HTTP 429, rate_limit_exceeded): Too many requests"
    );
    assert_eq!(
        *sleeps.lock().unwrap(),
        [Duration::from_secs(5), Duration::from_secs(5)]
    );
    assert_eq!(server.received().len(), 3);
    server.verify();
}

/// 423 (locked) is repeated like 429: the same attempts, the same growing pause, `Retry-After`
/// honoured; for an ordinary POST and for the message stream.
#[tokio::test]
async fn locked_is_retried_like_rate_limit() {
    let server = MockServer::start();
    let locked = || MockResponse::api_error(423, "locked", json!("Locked"));
    server
        .expect_request(Expectation::post(&path("/conversations")).respond(locked()))
        .expect_request(
            Expectation::post(&path("/conversations")).respond(locked().header("Retry-After", "3")),
        )
        .expect_request(
            Expectation::post(&path("/conversations"))
                .respond(MockResponse::json(200, &json!({"uuid": C}))),
        );
    let (api, sleeps) = client(&server);
    let created = api
        .create_conversation(&ConversationParams::default())
        .await
        .unwrap();
    assert_eq!(created.uuid, C);
    assert_eq!(
        *sleeps.lock().unwrap(),
        [Duration::from_secs(1), Duration::from_secs(3)]
    );
    server.verify();

    let server = MockServer::start();
    for _ in 0..3 {
        server.expect_request(
            Expectation::post(&path(&format!("/conversations/{C}/messages")))
                .respond(locked().header("Retry-After", "5")),
        );
    }
    let (api, sleeps) = client(&server);
    let err = api
        .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
        .await
        .err()
        .unwrap();
    assert!(matches!(err, ApiError::Http { status: 423, .. }), "{err:?}");
    assert_eq!(
        *sleeps.lock().unwrap(),
        [Duration::from_secs(5), Duration::from_secs(5)]
    );
    assert_eq!(server.received().len(), 3);
    server.verify();
}

#[tokio::test]
async fn network_failure_is_retried_once() {
    let server = MockServer::start();
    server
        .expect_request(Expectation::get(&path("/budget")).respond(MockResponse::disconnect()))
        .expect_request(
            Expectation::get(&path("/budget"))
                .respond(MockResponse::json(200, &json!({"limits": {}}))),
        )
        .expect_request(Expectation::get(&path("/budget")).respond(MockResponse::disconnect()))
        .expect_request(Expectation::get(&path("/budget")).respond(MockResponse::disconnect()));
    let (client, sleeps) = client(&server);
    client.budget().await.unwrap();
    assert_eq!(sleeps.lock().unwrap().len(), 1);
    let err = client.budget().await.unwrap_err();
    assert!(matches!(err, ApiError::Network { .. }), "{err:?}");
    assert_eq!(err.kind(), ErrorKind::Network);
    assert_eq!(sleeps.lock().unwrap().len(), 2);
    server.verify();
}

#[tokio::test]
async fn server_error_is_retried_once() {
    let server = MockServer::start();
    let internal = || MockResponse::api_error(500, "internal", json!("oops"));
    server
        .expect_request(
            Expectation::delete(&path(&format!("/conversations/{C}"))).respond(internal()),
        )
        .expect_request(
            Expectation::delete(&path(&format!("/conversations/{C}")))
                .respond(MockResponse::empty(204)),
        )
        .expect_request(
            Expectation::delete(&path(&format!("/conversations/{C}"))).respond(internal()),
        )
        .expect_request(
            Expectation::delete(&path(&format!("/conversations/{C}"))).respond(internal()),
        );
    let (client, _) = client(&server);
    client.delete_conversation(C).await.unwrap();
    let err = client.delete_conversation(C).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Server);
    server.verify();
}

#[tokio::test]
async fn slow_request_times_out() {
    let server = MockServer::start();
    for _ in 0..2 {
        server.expect_request(Expectation::get(&path("/budget")).respond(
            MockResponse::json(200, &json!({"limits": {}})).delay(Duration::from_millis(400)),
        ));
    }
    let (b, _) = builder(&server);
    let client = b
        .request_timeout(Duration::from_millis(100))
        .build()
        .unwrap();
    let err = client.budget().await.unwrap_err();
    assert_eq!(
        err,
        ApiError::Timeout {
            kind: TimeoutKind::Request
        }
    );
    // Both attempts arrive (one retry), then the server is dropped.
    wait_for_requests(&server, 2);
    server.verify();
}

#[tokio::test]
async fn requests_go_through_the_chosen_proxy() {
    let proxy = MockServer::start();
    proxy.expect_request(
        Expectation::post(&path("/conversations"))
            .respond(MockResponse::json(200, &json!({"uuid": C}))),
    );
    let through = proxy.url().replace("://", "://user:word@");
    let (builder, _) = builder(&proxy);
    let client = builder
        .base_url(format!("http://{}", closed_port_addr()))
        .proxy(Arc::new(move |url| {
            (url.scheme() == "http").then(|| through.clone())
        }))
        .build()
        .unwrap();
    let params = ConversationParams::default();
    assert_eq!(client.create_conversation(&params).await.unwrap().uuid, C);
    let request = &proxy.received()[0];
    // `user:word`.
    let expected = Some("Basic dXNlcjp3b3Jk");
    assert_eq!(request.header("proxy-authorization"), expected);
}

/// A proxy that asks for a password is told the address of the server and nothing else.
#[tokio::test]
async fn a_proxy_that_refuses_does_not_get_the_key() {
    use std::io::{Read as _, Write as _};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let through = format!("http://{address}");
    // Every request up to a connection that sends nothing.
    let proxy = std::thread::spawn(move || {
        let mut requests = Vec::new();
        loop {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut part = [0_u8; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                match stream.read(&mut part).unwrap() {
                    0 => break,
                    n => request.extend_from_slice(&part[..n]),
                }
            }
            if request.is_empty() {
                return requests;
            }
            let answer = "HTTP/1.1 407 Proxy Authentication Required\r\n\
                          Proxy-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\n\r\n";
            stream.write_all(answer.as_bytes()).unwrap();
            requests.push(String::from_utf8(request).unwrap());
        }
    });
    let client = ClientBuilder::new(ApiKey::parse(FAKE_KEY).unwrap())
        .base_url("https://api.example.com")
        .sleep_fn(Arc::new(|_| Box::pin(async {})))
        .proxy(Arc::new(move |_| Some(through.clone())))
        .build()
        .unwrap();
    let error = client.budget().await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Network, "{error}");
    drop(std::net::TcpStream::connect(address).unwrap());
    let requests = proxy.join().unwrap();
    // The request and its one repetition after a network failure.
    assert_eq!(requests.len(), 2, "{requests:?}");
    for request in requests {
        let start = "CONNECT api.example.com:443 HTTP/1.1\r\n";
        assert!(request.starts_with(start), "{request}");
        assert!(!request.contains(FAKE_KEY), "{request}");
        let request = request.to_ascii_lowercase();
        assert!(!request.contains("authorization"), "{request}");
    }
}

#[tokio::test]
async fn connection_refused_is_a_network_error() {
    let sleeps: Sleeps = Arc::default();
    let recorded = Arc::clone(&sleeps);
    let client = ClientBuilder::new(ApiKey::parse(FAKE_KEY).unwrap())
        .base_url(format!("http://{}", closed_port_addr()))
        .sleep_fn(Arc::new(move |d| {
            recorded.lock().unwrap().push(d);
            Box::pin(async {})
        }))
        .build()
        .unwrap();
    let err = client.budget().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Network);
    assert_eq!(sleeps.lock().unwrap().len(), 1);
    let err = client
        .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind(), ErrorKind::Network);
    assert_eq!(
        sleeps.lock().unwrap().len(),
        2,
        "a connection that was never established is retried for POST /messages too"
    );
}

// ---------- retry rules for requests with side effects ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostOutcome {
    Http(u16),
    Network,
    RequestTimeout,
    Other,
}

impl PostOutcome {
    fn of(result: &Result<(), ApiError>) -> Self {
        match result {
            Err(ApiError::Http { status, .. }) => Self::Http(*status),
            Err(ApiError::Network { .. }) => Self::Network,
            Err(ApiError::Timeout {
                kind: TimeoutKind::Request,
            }) => Self::RequestTimeout,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Default)]
struct PostRetryProbe {
    active: Option<usize>,
    retries: Vec<(Option<usize>, usize)>,
}

fn check_post_phase(
    earlier_requests: usize,
    (before, after): (usize, usize),
    retry_receipts: &[usize],
) -> Result<(), &'static str> {
    if before != earlier_requests {
        return Err("request arrived outside its phase");
    }
    match after.saturating_sub(before).cmp(&1) {
        std::cmp::Ordering::Less => return Err("expected POST was not recorded"),
        std::cmp::Ordering::Greater => return Err("a second HTTP request was recorded"),
        std::cmp::Ordering::Equal => {}
    }
    if retry_receipts.iter().any(|&recorded| recorded != before) {
        return Err("retry after a POST was recorded");
    }
    // Independent of any future production RetryPolicy default.
    if retry_receipts.len() > 1 {
        return Err("more than one retry before a recorded receipt");
    }
    Ok(())
}

#[test]
fn post_retry_receipt_witness_requires_one_send_and_no_retry_after_it() {
    assert_eq!(check_post_phase(2, (2, 3), &[]), Ok(()));
    assert_eq!(check_post_phase(2, (2, 3), &[2]), Ok(()));
    assert_eq!(
        check_post_phase(2, (2, 3), &[3]),
        Err("retry after a POST was recorded")
    );
    assert_eq!(
        check_post_phase(2, (2, 4), &[]),
        Err("a second HTTP request was recorded")
    );
    assert_eq!(
        check_post_phase(2, (2, 2), &[2]),
        Err("expected POST was not recorded")
    );
    assert_eq!(
        check_post_phase(2, (2, 3), &[2, 2]),
        Err("more than one retry before a recorded receipt")
    );
    assert_eq!(
        check_post_phase(2, (3, 4), &[]),
        Err("request arrived outside its phase")
    );
}

fn count_post_markers(
    recorded: &[naparnik_testkit::RecordedRequest],
    create_markers: &[&str; 3],
    title_route: &str,
) -> ([usize; 4], usize) {
    let mut matched = [0; 4];
    let mut unmatched = 0;
    let create_route = path("/conversations");
    for request in recorded {
        let phase = if request.method != "POST" {
            None
        } else if request.path == title_route && request.body.is_empty() {
            Some(3)
        } else if request.path == create_route {
            serde_json::from_slice::<serde_json::Value>(&request.body)
                .ok()
                .and_then(|body| {
                    let marker = body.get("title")?.as_str()?;
                    create_markers
                        .iter()
                        .position(|expected| *expected == marker)
                })
        } else {
            None
        };
        if let Some(phase) = phase {
            matched[phase] += 1;
        } else {
            unmatched += 1;
        }
    }
    (matched, unmatched)
}

#[test]
fn quiesced_post_count_separates_duplicate_marker_from_unmatched_request() {
    let create = |title: &str| naparnik_testkit::RecordedRequest {
        method: "POST".to_owned(),
        path: path("/conversations"),
        headers: Vec::new(),
        body: json!({ "title": title }).to_string().into_bytes(),
    };
    let markers = ["synthetic-a", "synthetic-b", "synthetic-c"];
    let audit = [create(markers[0]), create(markers[0]), create("unmatched")];
    assert_eq!(
        count_post_markers(&audit, &markers, "/synthetic-title-route"),
        ([2, 0, 0, 0], 1)
    );
}

#[tokio::test]
async fn post_is_not_repeated_after_5xx_timeout_or_a_broken_connection() {
    let markers = [
        "synthetic-post-500",
        "synthetic-post-disconnect",
        "synthetic-post-timeout",
    ];
    let title_route = path(&format!("/conversations/{C}/title"));
    let mut server = Arc::new(MockServer::start_draining());
    let probe = Arc::new(Mutex::new(PostRetryProbe::default()));
    let (observed_server, observed_probe) = (Arc::clone(&server), Arc::clone(&probe));
    let client = ClientBuilder::new(ApiKey::parse(FAKE_KEY).unwrap())
        .base_url(server.url())
        .request_timeout(Duration::from_millis(200))
        .sleep_fn(Arc::new(move |_| {
            let recorded = observed_server.received().len();
            let mut probe = observed_probe.lock().unwrap();
            let phase = probe.active;
            probe.retries.push((phase, recorded));
            Box::pin(async {})
        }))
        .build()
        .unwrap();

    let create = |marker| {
        Expectation::post(&path("/conversations")).json_body_contains(json!({"title": marker}))
    };
    server
        .expect_request(create(markers[0]).respond(MockResponse::api_error(
            500,
            "internal",
            json!("oops"),
        )))
        .expect_request(create(markers[1]).respond(MockResponse::disconnect()))
        .expect_request(create(markers[2]).respond(
            MockResponse::json(200, &json!({"uuid": C})).delay(Duration::from_millis(1500)),
        ))
        .expect_request(Expectation::post(&title_route).empty_body().respond(
            MockResponse::api_error(502, "connection", json!("bad gateway")),
        ));

    let mut receipts = [(0, 0); 4];
    let mut outcomes = [PostOutcome::Other; 4];
    for (phase, marker) in markers.into_iter().map(Some).chain([None]).enumerate() {
        let before = server.received().len();
        probe.lock().unwrap().active = Some(phase);
        let result = if let Some(title) = marker {
            let params = ConversationParams {
                title: Some(title.to_owned()),
                ..ConversationParams::default()
            };
            client.create_conversation(&params).await.map(|_| ())
        } else {
            client.generate_title(C).await.map(|_| ())
        };
        probe.lock().unwrap().active = None;
        receipts[phase] = (before, server.received().len());
        outcomes[phase] = PostOutcome::of(&result);
    }

    drop(client);
    // Keep the async runtime free to finish closing idle reqwest connections.
    let (drain, fixture_ok, recorded) = tokio::task::spawn_blocking(move || {
        let drain = Arc::get_mut(&mut server)
            .map(|server| server.drain_connections(Duration::from_secs(5)));
        (drain, server.try_verify().is_ok(), server.received())
    })
    .await
    .expect("bounded mock audit task lost");
    let total = recorded.len();
    let (matched, unmatched) = count_post_markers(&recorded, &markers, &title_route);
    let probe = probe.lock().unwrap();
    let mut phase_retries = receipts.map(|_| Vec::new());
    let mut out_of_phase = false;
    for &(phase, recorded) in &probe.retries {
        if let Some(bucket) = phase.and_then(|phase| phase_retries.get_mut(phase)) {
            bucket.push(recorded);
        } else {
            out_of_phase = true;
        }
    }
    // The mock records a request before its scripted reply, disconnect, or delay.
    // This is a witness for recorded HTTP requests, not a trace of TCP transmissions.
    let checks = std::array::from_fn::<_, 4, _>(|phase| {
        check_post_phase(phase, receipts[phase], &phase_retries[phase])
    });
    let expected = [
        PostOutcome::Http(500),
        PostOutcome::Network,
        PostOutcome::RequestTimeout,
        PostOutcome::Http(502),
    ];
    assert!(
        drain == Some(Ok(()))
            && fixture_ok
            && total == 4
            && matched == [1; 4]
            && unmatched == 0
            && !out_of_phase
            && checks.iter().all(Result::is_ok)
            && outcomes == expected,
        "drain={drain:?} fixture_ok={fixture_ok} total={total} matched={matched:?} unmatched={unmatched}; \
         orphan_retry={out_of_phase}; phases={markers:?}, title; \
         receipts={receipts:?} retries={:?} checks={checks:?} outcomes={outcomes:?}",
        probe.retries
    );
}

#[tokio::test]
async fn post_is_repeated_on_429() {
    let server = MockServer::start();
    server
        .expect_request(
            Expectation::post(&path("/conversations")).respond(
                MockResponse::api_error(429, "rate_limit_exceeded", json!("slow down"))
                    .header("Retry-After", "20")
                    .abort_after_body(),
            ),
        )
        .expect_request(
            Expectation::post(&path("/conversations"))
                .respond(MockResponse::json(200, &json!({"uuid": C}))),
        );
    let (client, sleeps) = client(&server);
    assert_eq!(
        client
            .create_conversation(&ConversationParams::default())
            .await
            .unwrap()
            .uuid,
        C
    );
    assert_eq!(*sleeps.lock().unwrap(), [Duration::from_secs(20)]);
    assert_eq!(server.received().len(), 2);
    server.verify();
}

#[tokio::test]
async fn broken_post_body_preserves_error_status_and_requires_a_complete_success() {
    let server = MockServer::start();
    for status in [402, 503, 200] {
        server.expect_request(
            Expectation::post(&path("/conversations"))
                .respond(MockResponse::json(status, &json!({"uuid": C})).abort_after_body()),
        );
    }
    let (client, sleeps) = client(&server);
    let params = ConversationParams::default();
    for status in [402, 503] {
        let err = client.create_conversation(&params).await.unwrap_err();
        assert_eq!(err.status(), Some(status));
    }
    let err = client.create_conversation(&params).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Network);
    assert!(sleeps.lock().unwrap().is_empty());
    server.verify();
}

#[tokio::test]
async fn put_is_repeated_after_5xx() {
    let server = MockServer::start();
    let put = || Expectation::put(&path(&format!("/conversations/{C}/title")));
    server
        .expect_request(put().respond(MockResponse::api_error(503, "internal", json!("busy"))))
        .expect_request(put().respond(MockResponse::json(200, &json!({"title": "t"}))));
    let (client, sleeps) = client(&server);
    client.set_title(C, "t").await.unwrap();
    assert_eq!(sleeps.lock().unwrap().len(), 1);
    server.verify();
}

#[tokio::test]
async fn compact_has_its_own_longer_timeout() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::post(&path(&format!("/conversations/{C}/compact"))).respond(
            MockResponse::json(
                200,
                &json!({"success": true, "result": {"status": "compact_finished"}}),
            )
            .delay(Duration::from_millis(600)),
        ),
    );
    let (b, _) = builder(&server);
    let client = b
        .request_timeout(Duration::from_millis(100))
        .compact_timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    assert_eq!(
        client.compact(C, "").await.unwrap(),
        CompactStatus::Finished
    );
    server.verify();
}

// ---------- connections that were never established ----------

/// What one DNS lookup of `localhost` does.
#[derive(Debug, Clone, Copy)]
enum Lookup {
    /// Never answers (a stalled resolver, as seen live).
    Stall,
    /// "No such host".
    Fail,
    /// Resolves to this address (its port is used: the base URL has none).
    To(std::net::SocketAddr),
}

/// A resolver that plays one [`Lookup`] per call and counts the calls.
#[derive(Debug)]
struct ScriptedResolver {
    script: Mutex<std::collections::VecDeque<Lookup>>,
    calls: Mutex<usize>,
}

impl ScriptedResolver {
    fn new(script: &[Lookup]) -> Arc<Self> {
        Arc::new(Self {
            script: Mutex::new(script.iter().copied().collect()),
            calls: Mutex::new(0),
        })
    }

    fn calls(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}

impl naparnik_api::dns::Resolve for ScriptedResolver {
    fn resolve(&self, _name: naparnik_api::dns::Name) -> naparnik_api::dns::Resolving {
        *self.calls.lock().unwrap() += 1;
        let step = self
            .script
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Lookup::Fail);
        Box::pin(async move {
            match step {
                Lookup::Stall => {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    Err("stalled".into())
                }
                Lookup::Fail => Err("no such host".into()),
                Lookup::To(addr) => Ok(Box::new(std::iter::once(addr)) as naparnik_api::dns::Addrs),
            }
        })
    }
}

fn server_addr(server: &MockServer) -> std::net::SocketAddr {
    server.url().trim_start_matches("http://").parse().unwrap()
}

/// Nothing listens there. A fixed port below the range the system hands out: a port that was
/// bound and released can go to the mock server of a test running beside this one.
fn closed_port_addr() -> std::net::SocketAddr {
    std::net::SocketAddr::from(([127, 0, 0, 1], 9))
}

/// A client for `http://localhost` (no port) that resolves through `resolver`.
fn resolving_client(server: &MockServer, resolver: &Arc<ScriptedResolver>) -> (Client, Sleeps) {
    let (b, sleeps) = builder(server);
    let client = b
        .base_url("http://localhost")
        .dns_resolver(Arc::clone(resolver) as Arc<dyn naparnik_api::dns::Resolve>)
        .connect_timeout(Duration::from_millis(300))
        .request_timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    (client, sleeps)
}

#[tokio::test]
async fn post_is_retried_when_the_connection_was_not_established() {
    let server = MockServer::start();
    let created = || {
        Expectation::post(&path("/conversations"))
            .respond(MockResponse::json(200, &json!({"uuid": C})))
    };
    server
        .expect_request(created())
        .expect_request(created())
        .expect_request(created());
    let addr = server_addr(&server);
    // Unresolvable, refused, connect timeout (a stalled lookup): each time the second attempt
    // reaches the server, and it sees exactly one request.
    for (n, first) in [Lookup::Fail, Lookup::To(closed_port_addr()), Lookup::Stall]
        .into_iter()
        .enumerate()
    {
        let resolver = ScriptedResolver::new(&[first, Lookup::To(addr)]);
        let (client, sleeps) = resolving_client(&server, &resolver);
        let created = client
            .create_conversation(&ConversationParams::default())
            .await;
        assert_eq!(
            created.map(|c| c.uuid).ok().as_deref(),
            Some(C),
            "{first:?}"
        );
        assert_eq!(resolver.calls(), 2, "{first:?}");
        assert_eq!(sleeps.lock().unwrap().len(), 1, "{first:?}");
        assert_eq!(server.received().len(), n + 1, "{first:?}");
    }
    server.verify();
}

#[tokio::test]
async fn a_connect_timeout_is_told_apart_and_retried_once() {
    let server = MockServer::start();
    for check in ["create", "send"] {
        let resolver = ScriptedResolver::new(&[Lookup::Stall, Lookup::Stall, Lookup::Stall]);
        let (client, sleeps) = resolving_client(&server, &resolver);
        let started = std::time::Instant::now();
        let err = match check {
            "create" => client
                .create_conversation(&ConversationParams::default())
                .await
                .unwrap_err(),
            _ => client
                .send_message(C, &OutgoingMessage::user(None, "q", vec![]))
                .await
                .err()
                .unwrap(),
        };
        assert_eq!(
            err,
            ApiError::Timeout {
                kind: TimeoutKind::Connect
            },
            "{check}"
        );
        assert_eq!(err.kind(), ErrorKind::Timeout);
        assert_eq!(resolver.calls(), 2, "{check}: one retry");
        assert_eq!(sleeps.lock().unwrap().len(), 1, "{check}");
        // The connect timeout ended it, not the request timeout (10 s).
        assert!(started.elapsed() < Duration::from_secs(5), "{check}");
    }
    assert!(server.received().is_empty());
    server.verify();
}
