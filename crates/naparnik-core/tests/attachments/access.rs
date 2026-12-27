use naparnik_core::permissions::Confirmations;
use naparnik_core::protocol::{ApprovalKind, Decision};
use naparnik_core::rewind::{Request, points};

use super::*;

const OLD: &str = "00000000-0000-4000-8000-000000000b49";
const READ: &str = "ReadResource";

#[tokio::test]
async fn the_second_refusal_blocks_the_entire_selection_and_keeps_its_reason() {
    let server = MockServer::start();
    let mut engine = start(&server, common::config());
    let mut both = draft(ASK, &[NAME]);
    both.files.push(UploadFile::new("changed.pdf", 1, |_| {
        Err("changed.pdf has changed".to_owned())
    }));
    engine.submit_attachments(both).unwrap();
    let events = turn(&mut engine).await;
    assert!(matches!(events.last(), Some(Event::Error { message, .. })
        if message.contains("changed.pdf has changed")));
    let returned = engine.take_attachment_draft().unwrap();
    assert_eq!(returned.files.len(), 2);
    assert!(returned.files.iter().all(|f| f.uploaded().is_none()));
    assert!(server.received().is_empty());
    server.verify();
}

fn read(id: &str) -> Value {
    json!({"uri":format!("attachment://{id}")})
}

async fn deny_one_read(engine: &mut EngineHandle) {
    loop {
        match next(engine).await {
            Event::ApprovalRequested {
                kind,
                request_id,
                always,
                ..
            } => {
                assert_eq!(kind, ApprovalKind::ServerTool);
                assert!(always.is_none());
                engine
                    .ops
                    .send(Op::Approval {
                        request_id,
                        decision: Decision::Deny { comment: None },
                    })
                    .unwrap();
                break;
            }
            Event::Error { message, .. } => panic!("{message}"),
            Event::TurnCompleted { .. } => panic!("read without a question"),
            _ => {}
        }
    }
    assert!(matches!(
        turn(engine).await.last(),
        Some(Event::TurnCompleted {
            denied_calls: 1,
            ..
        })
    ));
}

fn first_chat(server: &MockServer, files: bool) {
    if files {
        upload(server, "ready");
    }
    server.expect_request(
        Expectation::post(CHATS).respond(MockResponse::json(200, &json!({"uuid":OLD}))),
    );
    let stream = if files {
        echo(FILE, None)
    } else {
        SseBuilder::new().user_echo("u", None)
    };
    server.expect_request(
        Expectation::post(&format!("{CHATS}/{OLD}/messages")).respond(answer(stream, "u")),
    );
    budget(server);
}

#[tokio::test]
async fn new_conversation_does_not_inherit_read_access() {
    let server = MockServer::start();
    first_chat(&server, true);
    create(&server);
    send(
        &server,
        call(SseBuilder::new().user_echo("u", None), READ, &read(FILE)),
    );
    results(&server, "rejected", READ);
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    turn(&mut engine).await;
    engine.ops.send(Op::NewConversation).unwrap();
    input(&engine);
    deny_one_read(&mut engine).await;
    server.verify();
}

#[tokio::test]
async fn yolo_does_not_override_exact_uuid_or_always_ask() {
    for id in [FILE.to_ascii_uppercase(), OTHER.to_owned(), FILE.to_owned()] {
        let server = MockServer::start();
        upload(&server, "ready");
        create(&server);
        send(&server, call(echo(FILE, None), READ, &read(&id)));
        results(&server, "rejected", READ);
        let mut config = common::config();
        config.server_tools.auto_accept.push(READ.into());
        config.server_tools.always_ask = id == FILE;
        let policy =
            common::policy(PermissionMode::FullAuto).with_confirmations(Confirmations::SkipAll);
        let client = ClientBuilder::new(ApiKey::parse("test-key-for-files").unwrap())
            .base_url(server.url())
            .build()
            .unwrap();
        let mut engine = Engine::spawn(Arc::new(client), ToolRegistry::new(), policy, config);
        engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
        deny_one_read(&mut engine).await;
        server.verify();
    }
}

#[tokio::test]
async fn rewind_after_a_lost_or_reset_chat_uses_the_whole_journals_message_numbers() {
    for reset in [true, false] {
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
        first_chat(&server, false);
        let mut first = start(&server, config);
        input(&first);
        turn(&mut first).await;
        if reset {
            first.ops.send(Op::NewConversation).unwrap();
        } else {
            server.expect_request(Expectation::get(&format!("{CHATS}/{OLD}")).respond(missing()));
        }
        first.ops.send(Op::Shutdown).unwrap();
        first.task.await.unwrap();

        let mut resumed = common::config();
        resumed.resume_journal(&read_journal(&path).unwrap());
        assert_eq!(resumed.resume.is_none(), reset);
        resumed.journal = Some(Box::new(JournalWriter::append(&path).unwrap()));
        create(&server);
        plain(&server, None);
        upload(&server, "ready");
        send(&server, answer(echo(FILE, Some("a")), "u"));
        budget(&server);
        send(
            &server,
            call(
                SseBuilder::new().user_echo("u", Some("a")),
                READ,
                &read(FILE),
            ),
        );
        results(&server, "rejected", READ);
        let mut engine = start(&server, resumed);
        input(&engine);
        turn(&mut engine).await;
        engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
        assert!(matches!(
            turn(&mut engine).await.last(),
            Some(Event::TurnCompleted { .. })
        ));
        let marks = points(&read_journal(&path).unwrap().records);
        let last = marks.last().unwrap();
        assert_eq!(last.message, 2);
        engine
            .ops
            .send(Op::Rewind(Box::new(Request {
                message: last.message,
                to: Some(last.place.clone()),
                files: vec![],
            })))
            .unwrap();
        input(&engine);
        deny_one_read(&mut engine).await;
        server.verify();
    }
}
