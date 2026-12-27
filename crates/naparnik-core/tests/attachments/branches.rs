use async_trait::async_trait;
use naparnik_core::config::HookEvent;
use naparnik_core::engine::ResumeState;
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::protocol::{ApprovalKind, Decision};
use naparnik_core::rewind::{Request, points};
use naparnik_core::session::{JournalRecord, fork_journal};
use naparnik_core::tool::ToolContext;

use super::*;

const SEARCH: &str = "GrepResources";

fn search(id: &str) -> Value {
    json!({"scope":"attachment", "attachment_uuid":id, "pattern":"height"})
}

fn ask_for_file(server: &MockServer, allowed: bool) {
    send(
        server,
        call(
            SseBuilder::new().user_echo("u", Some("a")),
            SEARCH,
            &search(FILE),
        ),
    );
    results(server, if allowed { "ok" } else { "rejected" }, SEARCH);
}

#[tokio::test]
async fn fork_carries_the_branch_and_conversation_rewind_removes_the_later_grant() {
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
    create(&server);
    plain(&server, None);
    upload(&server, "ready");
    send(&server, answer(echo(FILE, Some("a")), "u"));
    budget(&server);
    let mut first = start(&server, config);
    input(&first);
    turn(&mut first).await;
    first.submit_attachments(draft(ASK, &[NAME])).unwrap();
    turn(&mut first).await;
    first.ops.send(Op::Shutdown).unwrap();
    first.task.await.unwrap();
    let fork = fork_journal(dir.path(), &path).unwrap();
    let journal = read_journal(&fork).unwrap();
    let mut resumed = common::config();
    resumed.resume = ResumeState::from_journal(&journal);
    resumed.non_interactive = true;
    resumed.journal = Some(Box::new(JournalWriter::append(&fork).unwrap()));
    let marks = points(&journal.records);
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[1].text, ASK);
    history(&server, MockResponse::json(200, &json!({"uuid":CHAT})));
    ask_for_file(&server, true);
    ask_for_file(&server, false);
    let mut engine = start(&server, resumed);
    assert!(matches!(
        next(&mut engine).await,
        Event::SessionStarted { .. }
    ));
    input(&engine);
    let events = turn(&mut engine).await;
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            executed_calls: 1,
            ..
        })
    ));
    engine
        .ops
        .send(Op::Rewind(Box::new(Request {
            message: marks[1].message,
            to: Some(marks[1].place.clone()),
            files: vec![],
        })))
        .unwrap();
    input(&engine);
    let events = turn(&mut engine).await;
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            denied_calls: 1,
            ..
        })
    ));
    assert!(
        !recap(&read_journal(&fork).unwrap())
            .user_messages
            .iter()
            .any(|t| t.contains("stored.pdf"))
    );
    assert!(
        recap(&read_journal(&path).unwrap())
            .user_messages
            .iter()
            .any(|t| t.contains("stored.pdf"))
    );
    server.verify();
}

#[tokio::test]
async fn ordinary_side_and_concluding_turns_never_inherit_references() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(&server, answer(echo(FILE, None), "u"));
    budget(&server);
    for _ in 0..3 {
        plain(&server, Some("a"));
    }
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    turn(&mut engine).await;
    for op in [
        Op::Btw { text: ASK.into() },
        Op::UserInput {
            text: "attachment://ordinary".into(),
        },
        Op::Conclude { text: ASK.into() },
    ] {
        engine.ops.send(op).unwrap();
        turn(&mut engine).await;
    }
    let requests = server.received();
    for request in requests.iter().skip(3).filter(|r| r.method == "POST") {
        assert!(request.json().get("attachments").is_none());
        assert!(!request.body_text().contains(FILE));
    }
    server.verify();
}

fn approve(engine: &EngineHandle, request_id: u64) {
    engine
        .ops
        .send(Op::Approval {
            request_id,
            decision: Decision::Allow,
        })
        .unwrap();
}

#[tokio::test]
async fn a_foreign_uuid_asks_once_per_call_and_a_busy_submission_never_joins_the_queue() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(&server, call(echo(FILE, None), SEARCH, &search(OTHER)));
    results(&server, "ok", SEARCH);
    let mut config = common::config();
    config.server_tools.auto_accept.push(SEARCH.into());
    let mut engine = start(&server, config);
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    loop {
        if let Event::ApprovalRequested {
            kind, request_id, ..
        } = next(&mut engine).await
        {
            assert_eq!(kind, ApprovalKind::ServerTool);
            engine
                .submit_attachments(draft("later", &["next.pdf"]))
                .unwrap();
            approve(&engine, request_id);
            break;
        }
    }
    turn(&mut engine).await;
    assert!(engine.queue.snapshot().is_empty());
    assert_eq!(engine.take_attachment_draft().unwrap().text, "later");
    server.verify();
}

#[tokio::test]
async fn new_clears_the_returned_draft() {
    let server = MockServer::start();
    upload(&server, "failed");
    create(&server);
    plain(&server, None);
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    turn(&mut engine).await;
    engine.ops.send(Op::NewConversation).unwrap();
    input(&engine);
    turn(&mut engine).await;
    assert!(engine.take_attachment_draft().is_none());
    server.verify();
}

struct BlockRead;

#[async_trait]
impl HookRunner for BlockRead {
    fn wants(&self, event: HookEvent, tool: Option<&str>) -> bool {
        event == HookEvent::BeforeTool && tool == Some("ReadResource")
    }

    async fn run(&self, _: HookCall, _: &ToolContext) -> HookAnswer {
        HookAnswer {
            refusal: Some(naparnik_core::sandbox::Refusal {
                model: "blocked".into(),
                screen: "blocked".into(),
            }),
            texts: vec![],
        }
    }
}

#[tokio::test]
async fn a_hook_can_block_an_attached_file_and_does_not_spend_the_limit() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    let read = json!({"uri":format!("attachment://{FILE}")}).to_string();
    let grep = search(FILE).to_string();
    let stream = echo(FILE, None).assistant_final(
        "a1",
        "u",
        "",
        &[
            (CALL, "ReadResource", &read),
            ("second", SEARCH, &grep),
            ("third", SEARCH, &grep),
        ],
        "tool_calls",
        None,
    );
    send(&server, MockResponse::sse(stream.build()));
    let result =
        SseBuilder::new().tool_message("t", "a1", "second", SEARCH, "ok", Some("READ_DATA"));
    send(&server, answer(result, "t"));
    budget(&server);
    let mut config = common::config();
    config.hooks = Some(Arc::new(BlockRead));
    config.server_tools.max_auto_accept_in_row = 1;
    config.non_interactive = true;
    let mut engine = start(&server, config);
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    turn(&mut engine).await;
    let body = server.received()[3].json();
    let results = body["content"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["status"], "rejected");
    assert_eq!(results[1]["status"], "accepted");
    assert_eq!(results[2]["status"], "rejected");
    server.verify();
}

#[test]
fn old_journals_need_no_conversion_and_old_readers_ignore_the_new_field() {
    use naparnik_core::session::JournalSink;
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum PreviousEvent {
        UserMessage { text: String },
    }

    let dir = tempfile::tempdir().unwrap();
    let meta = SessionMeta::new("work".into(), "work".into(), "https://example.org".into());
    let mut writer = JournalWriter::create(dir.path(), &meta).unwrap();
    writer.event(&Event::user(ASK.to_owned())).unwrap();
    let path = writer.path().unwrap();
    assert!(
        !std::fs::read_to_string(path)
            .unwrap()
            .contains("attachments")
    );
    let journal = read_journal(path).unwrap();
    let JournalRecord::Event {
        event: Event::UserMessage { attachments, .. },
        ..
    } = &journal.records[0]
    else {
        panic!("missing question");
    };
    assert!(attachments.is_empty());
    let event = Event::UserMessage {
        text: ASK.to_owned(),
        attachments: vec![naparnik_core::protocol::AttachmentMeta {
            uuid: FILE.into(),
            filename: NAME.into(),
            size_bytes: 6,
            kind: naparnik_api::AttachmentKind::Document,
        }],
    };
    let PreviousEvent::UserMessage { text } =
        serde_json::from_value(serde_json::to_value(event).unwrap()).unwrap();
    assert_eq!(text, ASK);
}

#[tokio::test]
async fn four_minutes_of_processing_require_an_explicit_answer() {
    let server = MockServer::start();
    upload(&server, "uploaded");
    let client = ClientBuilder::new(ApiKey::parse("test-key-for-wait").unwrap())
        .base_url(server.url())
        .sleep_fn(Arc::new(|_| Box::pin(std::future::pending())))
        .build()
        .unwrap();
    let mut engine = Engine::spawn(
        Arc::new(client),
        ToolRegistry::new(),
        common::policy(PermissionMode::Ask),
        common::config(),
    );
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    while !matches!(
        next(&mut engine).await,
        Event::AttachmentProgress {
            processing: true,
            ..
        }
    ) {}
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(241)).await;
    tokio::time::resume();
    loop {
        if let Event::ApprovalRequested {
            kind, request_id, ..
        } = next(&mut engine).await
        {
            assert_eq!(kind, ApprovalKind::ContinueTurn);
            engine
                .ops
                .send(Op::Approval {
                    request_id,
                    decision: Decision::Deny { comment: None },
                })
                .unwrap();
            break;
        }
    }
    assert_eq!(
        turn(&mut engine).await.last(),
        Some(&Event::TurnInterrupted)
    );
    assert!(engine.take_attachment_draft().is_some());
    server.verify();
}

#[tokio::test]
async fn an_explicit_retry_reuses_only_ready_files_and_rechecks_access() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let server = MockServer::start();
    upload(&server, "ready");
    let mut both = draft(ASK, &[NAME]);
    // Consent is still present at preflight, but withdrawn during the first upload.
    let allowed = AtomicBool::new(true);
    both.files
        .push(UploadFile::new("withdrawn.pdf", 1, move |_| {
            if allowed.swap(false, Ordering::Relaxed) {
                Ok(std::io::Cursor::new(Arc::from([1u8])))
            } else {
                Err("Consent withdrawn".to_owned())
            }
        }));
    let mut engine = start(&server, common::config());
    engine.submit_attachments(both).unwrap();
    assert!(matches!(
        turn(&mut engine).await.last(),
        Some(Event::Error { message, .. }) if message.contains("Consent withdrawn")
    ));
    let mut returned = engine.take_attachment_draft().unwrap();
    assert_eq!(returned.files.len(), 2);
    assert_eq!(returned.files[0].uploaded().unwrap().uuid, FILE);
    assert!(returned.files[1].uploaded().is_none());
    returned.files.pop();
    create(&server);
    send(&server, answer(echo(FILE, None), "u"));
    budget(&server);
    engine.submit_attachments(returned).unwrap();
    assert!(matches!(
        turn(&mut engine).await.last(),
        Some(Event::TurnCompleted { .. })
    ));
    server.verify();
}
