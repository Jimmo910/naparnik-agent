//! File uploads and branch permissions against the real HTTP client and a scripted service.

#![cfg(test)]

mod common;

#[path = "attachments/access.rs"]
mod access;
#[path = "attachments/branches.rs"]
mod branches;
#[path = "attachments/delivery.rs"]
mod delivery;

use std::sync::Arc;
use std::time::Duration;

use naparnik_api::{ApiKey, ClientBuilder};
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::{AttachmentDraft, Engine, EngineConfig, EngineHandle, UploadFile};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::session::{JournalWriter, SessionMeta, markdown, read_journal, recap};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::{Value, json};

const FILE: &str = "00000000-0000-4000-8000-000000000b45";
const OTHER: &str = "00000000-0000-4000-8000-000000000b46";
const CHAT: &str = "00000000-0000-4000-8000-000000000b47";
const UPLOAD: &str = "/public/v1/attachments?wait=false";
const CHATS: &str = "/public/v1/conversations";
const CALL: &str = "chatcmpl-tool-0000000000000b48";
const DATA: &[u8] = b"CANARY";
const ASK: &str = "Count the rows";
const NAME: &str = "totals.pdf";

fn metadata(id: &str, status: &str) -> Value {
    json!({"uuid":id,"status":status,"filename":"archive\\stored.pdf","size_bytes":6,
        "kind":"document","mime_type":"application/pdf","details":{"preview":"PREVIEW_DATA"}})
}

fn upload(server: &MockServer, status: &str) {
    server.expect_request(
        Expectation::post(UPLOAD).respond(MockResponse::json(200, &metadata(FILE, status))),
    );
}

fn check(server: &MockServer, reply: MockResponse) {
    server
        .expect_request(Expectation::get(&format!("/public/v1/attachments/{FILE}")).respond(reply));
}

fn create(server: &MockServer) {
    server.expect_request(
        Expectation::post(CHATS).respond(MockResponse::json(200, &json!({"uuid":CHAT}))),
    );
}

fn send(server: &MockServer, response: MockResponse) {
    server.expect_request(Expectation::post(&format!("{CHATS}/{CHAT}/messages")).respond(response));
}

fn budget(server: &MockServer) {
    server.expect_request(
        Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &json!({}))),
    );
}

fn echo(id: &str, parent: Option<&str>) -> SseBuilder {
    SseBuilder::new().packet(&json!({"uuid":"u","role":"user","type":"chat_skill_user",
        "finished":true,"parent_uuid":parent,"content":null,"attachments":[{"uuid":id}]}))
}

fn answer(stream: SseBuilder, parent: &str) -> MockResponse {
    MockResponse::sse(
        stream
            .assistant_final("a", parent, "ok", &[], "stop", None)
            .build(),
    )
}

fn start(server: &MockServer, mut config: EngineConfig) -> EngineHandle {
    let client = ClientBuilder::new(ApiKey::parse("test-key-for-files").unwrap())
        .base_url(server.url())
        .sleep_fn(Arc::new(|d| {
            assert_eq!(d, Duration::from_secs(3));
            Box::pin(async {})
        }))
        .build()
        .unwrap();
    config.sleep = Arc::new(|d| {
        assert_eq!(d, Duration::from_secs(2));
        Box::pin(async {})
    });
    Engine::spawn(
        Arc::new(client),
        ToolRegistry::new(),
        common::policy(PermissionMode::Ask),
        config,
    )
}

fn snapshot(name: &str, data: Vec<u8>) -> UploadFile {
    let bytes: Arc<[u8]> = data.into();
    UploadFile::new(name, bytes.len() as u64, move |_| {
        Ok(std::io::Cursor::new(Arc::clone(&bytes)))
    })
}

fn draft(text: &str, names: &[&str]) -> AttachmentDraft {
    let files = names
        .iter()
        .map(|name| snapshot(name, DATA.to_vec()))
        .collect();
    AttachmentDraft::new(text.into(), files)
}

async fn next(engine: &mut EngineHandle) -> Event {
    tokio::time::timeout(Duration::from_secs(10), engine.events.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn turn(engine: &mut EngineHandle) -> Vec<Event> {
    let mut events = Vec::new();
    loop {
        let event = next(engine).await;
        let done = matches!(
            event,
            Event::Error { .. } | Event::TurnInterrupted | Event::TurnCompleted { .. }
        );
        events.push(event);
        if done {
            return events;
        }
    }
}

fn input(engine: &EngineHandle) {
    engine.ops.send(Op::UserInput { text: ASK.into() }).unwrap();
}

fn call(stream: SseBuilder, tool: &str, args: &Value) -> MockResponse {
    MockResponse::sse(
        stream
            .assistant_final(
                "a1",
                "u",
                "",
                &[(CALL, tool, &args.to_string())],
                "tool_calls",
                None,
            )
            .build(),
    )
}

fn results(server: &MockServer, status: &str, name: &str) {
    let result = SseBuilder::new().tool_message("t", "a1", CALL, name, status, Some("READ_DATA"));
    send(server, answer(result, "t"));
    budget(server);
}

#[tokio::test]
async fn a_tool_name_is_never_permission_to_read() {
    for (tool, args) in [
        (
            "ReadResource",
            json!({"uri":format!("attachment://{FILE}")}),
        ),
        ("GrepResources", json!({"scope":"attachment","pattern":"n"})),
    ] {
        let server = MockServer::start();
        create(&server);
        send(
            &server,
            call(SseBuilder::new().user_echo("u", None), tool, &args),
        );
        results(&server, "rejected", tool);
        let mut config = common::config();
        config.non_interactive = true;
        config.server_tools.auto_accept.push(tool.into());
        let mut engine = start(&server, config);
        input(&engine);
        let events = turn(&mut engine).await;
        assert!(matches!(
            events.last(),
            Some(Event::TurnCompleted {
                denied_calls: 1,
                ..
            })
        ));
        assert_eq!(
            server.received()[2].json()["content"][0]["status"],
            "rejected"
        );
        server.verify();
    }
}

#[tokio::test]
async fn deduplicated_upload_waits_and_read_results_never_reach_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = common::config();
    let meta = SessionMeta::new(
        config.cwd.clone(),
        config.project_root.clone(),
        "https://example.org".into(),
    );
    let writer = JournalWriter::create(dir.path(), &meta).unwrap();
    let path = writer.path().unwrap().to_owned();
    config.journal = Some(Box::new(writer));
    let server = MockServer::start();
    upload(&server, "uploaded");
    check(&server, MockResponse::json(200, &metadata(FILE, "ready")));
    upload(&server, "ready");
    create(&server);
    send(
        &server,
        call(
            echo(FILE, None),
            "ReadResource",
            &json!({"uri":format!("attachment://{FILE}")}),
        ),
    );
    results(&server, "ok", "ReadResource");
    let mut engine = start(&server, config);
    engine
        .submit_attachments(draft(ASK, &["local-dir/report.pdf", NAME]))
        .unwrap();
    let events = turn(&mut engine).await;
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            executed_calls: 1,
            ..
        })
    ));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::AttachmentProgress { sent: 6, .. }))
    );
    let requests = server.received();
    assert_eq!(requests[4].json()["attachments"], json!([{"uuid":FILE}]));
    assert_eq!(requests[5].json()["content"][0]["status"], "accepted");
    assert!(requests[5].json().get("attachments").is_none());
    assert!(!requests.iter().any(|r| r.body_text().contains("local-dir")));
    let journal = read_journal(&path).unwrap();
    assert_eq!(journal.user_messages(), [ASK]);
    let recap = recap(&journal);
    assert!(recap.user_messages[0].contains("stored.pdf"));
    assert!(recap.user_messages[0].contains('6'));
    let log = std::fs::read_to_string(&path).unwrap();
    assert!(log.contains(FILE));
    let visible = format!("{log} {events:?} {}", markdown(&journal));
    for hidden in [
        "CANARY",
        "Q0FOQVJZ",
        "archive",
        "local-dir",
        "PREVIEW_DATA",
        "READ_DATA",
    ] {
        assert!(!visible.contains(hidden), "{visible}");
    }
    assert!(engine.take_attachment_draft().is_none());
    server.verify();
}

#[tokio::test]
async fn failed_on_success_and_empty_input_return_every_file() {
    for text in [ASK, "   "] {
        let server = MockServer::start();
        if text == ASK {
            upload(&server, "failed");
        }
        let mut engine = start(&server, common::config());
        engine
            .submit_attachments(draft(text, &[NAME, "second.pdf"]))
            .unwrap();
        let events = turn(&mut engine).await;
        assert!(matches!(events.last(), Some(Event::Error { .. })));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, Event::UserMessage { .. }))
        );
        let returned = engine.take_attachment_draft().unwrap();
        assert_eq!(returned.text, text);
        assert_eq!(returned.files.len(), 2);
        server.verify();
    }
}

#[tokio::test]
async fn interrupt_in_the_second_body_keeps_both_snapshots_and_the_first_uuid() {
    let server = MockServer::start();
    upload(&server, "ready");
    server.expect_request(Expectation::post(UPLOAD).respond(
        MockResponse::json(200, &metadata(OTHER, "ready")).delay(Duration::from_secs(10)),
    ));
    let mut engine = start(&server, common::config());
    let mut both = draft(ASK, &[NAME]);
    both.files
        .push(snapshot("large.pdf", vec![42; 8 * 1024 * 1024]));
    engine.submit_attachments(both).unwrap();
    loop {
        if let Event::AttachmentProgress {
            index: 2,
            sent,
            size_bytes,
            ..
        } = next(&mut engine).await
            && sent > 0
            && sent < size_bytes
        {
            engine.ops.send(Op::Interrupt).unwrap();
            break;
        }
    }
    let events = turn(&mut engine).await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Notice { message } if message.contains("stored.pdf")))
    );
    let returned = engine.take_attachment_draft().unwrap();
    assert_eq!(returned.text, ASK);
    assert_eq!(returned.files[0].uploaded().unwrap().uuid, FILE);
    assert_eq!(returned.files[1].size_bytes(), 8 * 1024 * 1024);
    assert!(returned.files[1].uploaded().is_none());
    // An aborted body may not even reach the mock's request handler.
    if let Err(why) = server.try_verify() {
        assert!(why.contains("expected request was not received"), "{why}");
    }
    assert!(server.received().iter().all(|r| r.path == UPLOAD));
}

fn pending() -> MockResponse {
    MockResponse::api_error(
        409,
        "attachment_not_ready",
        json!({
            "message":"pending", "attachment_uuid":FILE, "status":"processing"
        }),
    )
}

#[tokio::test]
async fn only_not_ready_polls_and_both_retries_keep_the_same_message() {
    for conflict in [true, false] {
        let server = MockServer::start();
        upload(&server, "ready");
        create(&server);
        if conflict {
            send(
                &server,
                MockResponse::api_error(409, "conflict", json!("busy")),
            );
        } else {
            send(&server, pending());
            check(
                &server,
                MockResponse::json(200, &metadata(FILE, "processing")),
            );
            check(&server, MockResponse::json(200, &metadata(FILE, "ready")));
        }
        send(&server, answer(echo(FILE, None), "u"));
        budget(&server);
        let mut engine = start(&server, common::config());
        engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
        let events = turn(&mut engine).await;
        assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
        let requests = server.received();
        assert_eq!(requests[2].json(), requests[requests.len() - 2].json());
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::UserMessage { .. }))
                .count(),
            1
        );
        server.verify();
    }
}

#[tokio::test]
async fn a_second_not_ready_is_final() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(&server, pending());
    check(&server, MockResponse::json(200, &metadata(FILE, "ready")));
    send(&server, pending());
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    assert!(matches!(
        turn(&mut engine).await.last(),
        Some(Event::Error { .. })
    ));
    assert!(engine.take_attachment_draft().is_some());
    server.verify();
}

fn missing() -> MockResponse {
    MockResponse::api_error(404, "resource_not_found", json!("no such resource"))
}

fn history(server: &MockServer, response: MockResponse) {
    server.expect_request(Expectation::get(&format!("{CHATS}/{CHAT}")).respond(response));
}

fn plain(server: &MockServer, parent: Option<&str>) {
    send(
        server,
        answer(SseBuilder::new().user_echo("plain", parent), "plain"),
    );
    budget(server);
}

#[tokio::test]
async fn only_a_confirmed_missing_chat_can_replace_the_conversation() {
    for deleted in [false, true] {
        let server = MockServer::start();
        create(&server);
        plain(&server, None);
        upload(&server, "ready");
        send(&server, missing());
        if deleted {
            check(&server, MockResponse::json(200, &metadata(FILE, "ready")));
            history(&server, missing());
            create(&server);
            send(&server, answer(echo(FILE, None), "u"));
            budget(&server);
        } else {
            check(&server, missing());
            plain(&server, Some("a"));
        }
        let mut engine = start(&server, common::config());
        input(&engine);
        turn(&mut engine).await;
        engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
        let events = turn(&mut engine).await;
        assert_eq!(
            matches!(events.last(), Some(Event::TurnCompleted { .. })),
            deleted
        );
        if !deleted {
            assert!(engine.take_attachment_draft().is_some());
            input(&engine);
            turn(&mut engine).await;
            let req = server.received()[6].json();
            assert_eq!(req["parent_uuid"], "a");
            assert!(req.get("attachments").is_none());
        }
        server.verify();
    }
}

#[tokio::test]
async fn after_a_cut_parent_text_and_files_must_all_match() {
    for (id, text, parent, confirmed) in [
        (FILE, ASK, None, true),
        (OTHER, ASK, None, false),
        (FILE, "different", None, false),
        (FILE, ASK, Some("another"), false),
    ] {
        let server = MockServer::start();
        upload(&server, "ready");
        create(&server);
        send(&server, MockResponse::disconnect());
        history(
            &server,
            MockResponse::json(
                200,
                &json!({"uuid":CHAT, "messages":[
                    {"uuid":"u","role":"user","parent_uuid":parent,"content":text,"attachments":[{"uuid":id}]},
                    {"uuid":"a","role":"assistant","parent_uuid":"u","content":{"content":"saved answer"}}
                ]}),
            ),
        );
        let mut engine = start(&server, common::config());
        engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
        let events = turn(&mut engine).await;
        assert_eq!(
            events
                .iter()
                .any(|e| matches!(e, Event::UserMessage { attachments, .. }
            if attachments.len() == 1 && attachments[0].uuid == FILE)),
            confirmed,
            "{events:?}"
        );
        assert_eq!(
            events.iter().any(|e| matches!(
                e,
                Event::AssistantMessage {
                    perhaps_cut: true,
                    ..
                }
            )),
            confirmed
        );
        assert_eq!(engine.take_attachment_draft().is_none(), confirmed);
        assert_eq!(delivery::uncertain(&events), !confirmed);
        assert!(matches!(events.last(), Some(Event::Error { .. })));
        server.verify();
    }
}

#[tokio::test]
async fn a_mismatched_echo_cannot_grant_permission_or_confirm_delivery() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(&server, answer(echo(OTHER, None), "u"));
    history(
        &server,
        MockResponse::json(200, &json!({"uuid":CHAT,"messages":[]})),
    );
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::UserMessage { .. } | Event::AssistantMessage { .. }
    )));
    assert!(delivery::uncertain(&events));
    assert!(engine.take_attachment_draft().is_some());
    server.verify();
}
