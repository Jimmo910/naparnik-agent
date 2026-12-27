use std::sync::Arc;
use std::time::Duration;

use naparnik_api::{ApiKey, ClientBuilder};
use naparnik_core::backend::Backend;
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::{AttachmentDraft, UploadFile};
use naparnik_core::protocol::Event;
use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::json;

use super::LastBudget;
use crate::context::Context;
use crate::session::{self, Mcp, Setup, Source};

const FILE: &str = "00000000-0000-4000-8000-000000000c01";
const PARENT: &str = "00000000-0000-4000-8000-000000000c02";
const CHILD: &str = "00000000-0000-4000-8000-000000000c03";
const CHATS: &str = "/public/v1/conversations";

fn file() -> MockResponse {
    MockResponse::json(
        200,
        &json!({"uuid":FILE,"filename":"notes.pdf","size_bytes":1,
        "kind":"document","mime_type":"application/pdf","status":"ready"}),
    )
}

#[tokio::test]
async fn the_budget_wrapper_keeps_the_same_attachment_client() {
    let server = MockServer::start();
    server.expect_request(
        Expectation::get(&format!("/public/v1/attachments/{FILE}")).respond(file()),
    );
    let client = ClientBuilder::new(ApiKey::parse("test-key-for-files").unwrap())
        .base_url(server.url())
        .build()
        .unwrap();
    let wrapped = LastBudget::new(Arc::new(client));
    let same = wrapped.attachment_client().unwrap();
    assert_eq!(same.get_attachment(FILE).await.unwrap().uuid, FILE);
    server.verify();
}

fn create(server: &MockServer, id: &str) {
    server.expect_request(
        Expectation::post(CHATS).respond(MockResponse::json(200, &json!({"uuid":id}))),
    );
}

fn send(server: &MockServer, id: &str, stream: SseBuilder) {
    server.expect_request(
        Expectation::post(&format!("{CHATS}/{id}/messages"))
            .respond(MockResponse::sse(stream.into_bytes())),
    );
}

fn budget(server: &MockServer) {
    server.expect_request(
        Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &json!({}))),
    );
}

fn parent_and_agent(server: &MockServer) {
    server.expect_request(Expectation::post("/public/v1/attachments?wait=false").respond(file()));
    create(server, PARENT);
    let echo = SseBuilder::new().packet(&json!({"uuid":"u","role":"user","type":"chat_skill_user",
        "finished":true,"parent_uuid":null,"content":null,"attachments":[{"uuid":FILE}]}));
    let args = json!({"title":"study", "task":"study", "role":"research"}).to_string();
    let calls = [("c1", "run_agent", args.as_str())];
    send(
        server,
        PARENT,
        echo.assistant_final("a1", "u", "", &calls, "tool_calls", None),
    );
    budget(server);
    create(server, CHILD);
    let args = json!({"uri":format!("attachment://{FILE}")}).to_string();
    let calls = [("c2", "ReadResource", args.as_str())];
    let echo = SseBuilder::new().user_echo("uc", None);
    send(
        server,
        CHILD,
        echo.assistant_final("ac", "uc", "", &calls, "tool_calls", None),
    );
    let echo = SseBuilder::new().tool_message("tc", "ac", "c2", "ReadResource", "rejected", None);
    send(
        server,
        CHILD,
        echo.assistant_final("end", "tc", "done", &[], "stop", None),
    );
    budget(server);
    server.expect_request(
        Expectation::delete(&format!("{CHATS}/{CHILD}")).respond(MockResponse::empty(204)),
    );
    let echo = SseBuilder::new().tool_message("t", "a1", "c1", "run_agent", "ok", None);
    send(
        server,
        PARENT,
        echo.assistant_final("a2", "t", "done", &[], "stop", None),
    );
    budget(server);
}

#[tokio::test]
async fn a_research_agent_neither_receives_nor_can_read_the_parents_attachment() {
    let tmp = tempfile::tempdir().unwrap();
    let server = MockServer::start();
    parent_and_agent(&server);
    let ctx = Context::fixture(tmp.path(), &server.url(), "fake-key").unwrap();
    let setup = Setup {
        mode: Some(PermissionMode::FullAuto),
        max_rounds: None,
        non_interactive: false,
        persist_rules: false,
        ignore_budget: false,
        prefetch_budget: false,
        yolo: false,
    };
    let mut session = session::start(&ctx, setup, Source::New { journal: false }, Mcp::Start)
        .await
        .unwrap();
    let file = UploadFile::new("notes.pdf", 1, |_| {
        Ok(std::io::Cursor::new(Arc::from([1u8])))
    });
    session
        .handle
        .submit_attachments(AttachmentDraft::new("study".into(), vec![file]))
        .unwrap();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(20), session.handle.events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::TurnCompleted { .. } => break,
            Event::ApprovalRequested { .. } | Event::Error { .. } => panic!("{event:?}"),
            _ => {}
        }
    }
    session.close().await;
    let requests = server.received();
    assert_eq!(requests[2].json()["attachments"][0]["uuid"], FILE);
    assert!(requests[5].json().get("attachments").is_none());
    assert!(!requests[5].body_text().contains(FILE));
    assert_eq!(requests[6].json()["content"][0]["status"], "rejected");
    server.verify();
}
