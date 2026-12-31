use super::*;

const INITIAL: &str = "question-one";
const STOPPED: &str = "unfinished-answer";

fn stop_after_text(server: &MockServer) {
    create(server);
    let begun = SseBuilder::new()
        .user_echo(INITIAL, None)
        .assistant_start(STOPPED, INITIAL)
        .text(STOPPED, "start");
    send(
        server,
        MockResponse::sse_paused(begun.into_bytes(), Arc::default(), Vec::new()),
    );
}

async fn interrupt_answer(engine: &mut EngineHandle) {
    input(engine);
    while !matches!(next(engine).await, Event::TextDelta { .. }) {}
    engine.ops.send(Op::Interrupt).unwrap();
    assert_eq!(turn(engine).await.last(), Some(&Event::TurnInterrupted));
}

fn moved() -> SseBuilder {
    SseBuilder::new().packet(&json!({
        "uuid":"u","role":"user","type":"chat_skill_user","finished":true,
        "parent_uuid":STOPPED,"content":null,"attachments":[{"uuid":FILE}],
        "diagnostics":{"reanchored":true,"anchor":INITIAL,"branch_tail":STOPPED}
    }))
}

#[tokio::test]
async fn an_echo_behind_a_stopped_answer_confirms_once_even_if_the_stream_breaks() {
    for cut in [false, true] {
        let server = MockServer::start();
        stop_after_text(&server);
        upload(&server, "ready");
        if cut {
            send(&server, MockResponse::sse(moved().into_bytes()));
            history(
                &server,
                MockResponse::json(
                    200,
                    &json!({"uuid":CHAT,"messages":[
                        {"uuid":"u","role":"user","parent_uuid":STOPPED,"content":null},
                        {"uuid":"a","role":"assistant","parent_uuid":"u","content":{"content":"ok"}}
                    ]}),
                ),
            );
        } else {
            send(&server, answer(moved(), "u"));
            budget(&server);
        }
        plain(&server, Some("a"));
        let mut engine = start(&server, common::config());
        interrupt_answer(&mut engine).await;
        engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
        let events = turn(&mut engine).await;
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::UserMessage { .. }))
                .count(),
            1
        );
        assert!(events.iter().any(|e| matches!(e,
            Event::AssistantMessage { text, perhaps_cut, .. } if text == "ok" && *perhaps_cut == cut
        )), "{events:?}");
        assert!(!uncertain(&events));
        assert!(engine.take_attachment_draft().is_none());
        input(&engine);
        turn(&mut engine).await;
        let requests = server.received();
        let posts: Vec<_> = requests
            .iter()
            .filter(|r| r.path.ends_with("/messages"))
            .collect();
        assert_eq!(posts.len(), 3);
        assert_eq!(posts[1].json()["parent_uuid"], INITIAL);
        assert_eq!(posts[2].json()["parent_uuid"], "a");
        server.verify();
    }
}

#[tokio::test]
async fn a_question_after_btw_can_arrive_under_the_side_answer() {
    let server = MockServer::start();
    create(&server);
    plain(&server, None);
    let side = SseBuilder::new()
        .user_echo("side", Some("a"))
        .assistant_final("side-end", "side", "ok", &[], "stop", None);
    send(&server, MockResponse::sse(side.into_bytes()));
    budget(&server);
    upload(&server, "ready");
    send(&server, answer(echo(FILE, Some("side-end")), "u"));
    budget(&server);
    let mut engine = start(&server, common::config());
    input(&engine);
    turn(&mut engine).await;
    engine
        .ops
        .send(Op::Btw {
            text: "aside".into(),
        })
        .unwrap();
    turn(&mut engine).await;
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert!(engine.take_attachment_draft().is_none());
    assert_eq!(server.received()[6].json()["parent_uuid"], "a");
    server.verify();
}

#[tokio::test]
async fn a_moved_plain_echo_still_reports_the_saved_question() {
    let server = MockServer::start();
    stop_after_text(&server);
    let echo = SseBuilder::new().user_echo("moved", Some(STOPPED));
    send(&server, MockResponse::sse(echo.into_bytes()));
    history(
        &server,
        MockResponse::json(
            200,
            &json!({"uuid":CHAT,"messages":[
                {"uuid":"moved","role":"user","parent_uuid":STOPPED,"content":ASK}
            ]}),
        ),
    );
    let mut engine = start(&server, common::config());
    interrupt_answer(&mut engine).await;
    input(&engine);
    let events = turn(&mut engine).await;
    assert!(
        events.iter().any(|e| matches!(e, Event::Notice { message }
        if message.contains("Сообщение можно не повторять"))),
        "{events:?}"
    );
    server.verify();
}

pub(super) fn uncertain(events: &[Event]) -> bool {
    events.iter().any(|e| {
        matches!(e, Event::Notice { message }
        if message.contains("Сервис мог уже принять сообщение")
            && message.contains("Проверьте диалог") && message.contains("stored.pdf"))
    })
}

fn ignored() -> SseBuilder {
    SseBuilder::new()
        .diagnostics(json!({"ignored_tool_call_ids":[CALL]}))
        .tool_message("t", "earlier", CALL, "ReadResource", "ignored", None)
}

async fn confirm_after_ignored(
    server: &MockServer,
    engine: &mut EngineHandle,
    draft: AttachmentDraft,
) {
    let stream = ignored().raw(&echo(FILE, Some("t")).build());
    send(server, answer(stream, "u"));
    budget(server);
    plain(server, Some("a"));
    engine.submit_attachments(draft).unwrap();
    let events = turn(engine).await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::UserMessage { .. }))
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::AssistantMessage { text, .. } if text == "ok"))
    );
    let warnings: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Warning { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("проигнорировал вызовы инструментов"));
    assert!(engine.take_attachment_draft().is_none());
    input(engine);
    turn(engine).await;
    let requests = server.received();
    let next_post = requests
        .iter()
        .rfind(|r| r.path.ends_with("/messages"))
        .unwrap();
    assert_eq!(next_post.json()["parent_uuid"], "a");
    server.verify();
}

#[tokio::test]
async fn an_ignored_call_and_its_diagnostics_can_precede_the_question_echo() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    let mut engine = start(&server, common::config());
    confirm_after_ignored(&server, &mut engine, draft(ASK, &[NAME])).await;
}

#[tokio::test]
async fn a_cut_after_an_ignored_call_leaves_the_draft_and_parent_intact() {
    let server = MockServer::start();
    create(&server);
    plain(&server, None);
    upload(&server, "ready");
    send(&server, MockResponse::sse(ignored().into_bytes()));
    // Treating the tool echo as ours would pick up an unrelated answer.
    history(
        &server,
        MockResponse::json(
            200,
            &json!({"uuid":CHAT,"messages":[
                {"uuid":"t","role":"tool","parent_uuid":"earlier",
                 "content":{"status":"ignored","tool_call_id":CALL}},
                {"uuid":"other","role":"assistant","parent_uuid":"t","content":{"content":"unrelated"}}
            ]}),
        ),
    );
    plain(&server, Some("a"));
    let mut engine = start(&server, common::config());
    input(&engine);
    turn(&mut engine).await;
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    assert!(uncertain(&events));
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::UserMessage { .. } | Event::AssistantMessage { .. }
    )));
    assert_eq!(engine.take_attachment_draft().unwrap().text, ASK);
    input(&engine);
    turn(&mut engine).await;
    assert_eq!(server.received()[6].json()["parent_uuid"], "a");
    server.verify();
}

#[tokio::test]
async fn interrupt_after_post_warns_of_possible_delivery_without_a_resend() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(
        &server,
        answer(echo(FILE, None), "u").delay(Duration::from_secs(20)),
    );
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while server.received().len() < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    engine.ops.send(Op::Interrupt).unwrap();
    let events = turn(&mut engine).await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert!(uncertain(&events));
    let returned = engine.take_attachment_draft().unwrap();
    assert_eq!(returned.text, ASK);
    assert_eq!(server.received().len(), 3);
    confirm_after_ignored(&server, &mut engine, returned).await;
}

#[tokio::test]
async fn a_gateway_timeout_on_post_warns_of_possible_delivery_without_a_resend() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(&server, MockResponse::empty(504));
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    assert!(matches!(events.last(), Some(Event::Error { .. })));
    assert!(uncertain(&events));
    assert_eq!(engine.take_attachment_draft().unwrap().text, ASK);
    server.verify();
}

#[tokio::test]
async fn a_timeout_without_an_echo_warns_and_looks_up_the_question_only_once() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(
        &server,
        MockResponse::sse_paused(b": connected\n\n".to_vec(), Arc::default(), Vec::new()),
    );
    history(&server, MockResponse::json(200, &json!({"uuid": CHAT})));
    let client = ClientBuilder::new(ApiKey::parse("test-key-for-timeout").unwrap())
        .base_url(server.url())
        .stream_idle_timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let mut engine = Engine::spawn(
        Arc::new(client),
        ToolRegistry::new(),
        common::policy(PermissionMode::Ask),
        common::config(),
    );
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    assert!(matches!(
        events.last(),
        Some(Event::Error {
            kind: naparnik_api::ErrorKind::Timeout,
            ..
        })
    ));
    assert!(uncertain(&events));
    assert!(engine.take_attachment_draft().is_some());
    server.verify();
}

#[tokio::test]
async fn a_failed_lookup_cannot_erase_the_upload_or_force_a_second_one() {
    for lookup in [
        MockResponse::empty(500),
        MockResponse::disconnect(),
        MockResponse::json(200, &metadata(FILE, "processing")),
    ] {
        let server = MockServer::start();
        upload(&server, "ready");
        create(&server);
        send(&server, missing());
        check(&server, lookup);
        send(&server, answer(echo(FILE, None), "u"));
        budget(&server);
        let mut engine = start_without_get_retries(&server);
        engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
        let events = turn(&mut engine).await;
        assert!(!uncertain(&events));
        assert!(events.iter().any(|e| matches!(e, Event::Notice { message }
            if message.contains("stored.pdf"))));
        let returned = engine.take_attachment_draft().unwrap();
        assert_eq!(returned.files[0].uploaded().unwrap().uuid, FILE);
        engine.submit_attachments(returned).unwrap();
        assert!(matches!(
            turn(&mut engine).await.last(),
            Some(Event::TurnCompleted { .. })
        ));
        server.verify();
    }
}

fn start_without_get_retries(server: &MockServer) -> EngineHandle {
    let client = ClientBuilder::new(ApiKey::parse("test-key-for-files").unwrap())
        .base_url(server.url())
        .retry_policy(naparnik_api::RetryPolicy {
            network_retries: 0,
            server_error_retries: 0,
            ..Default::default()
        })
        .build()
        .unwrap();
    Engine::spawn(
        Arc::new(client),
        ToolRegistry::new(),
        common::policy(PermissionMode::Ask),
        common::config(),
    )
}

#[tokio::test]
async fn upload_rate_limit_names_the_wait_without_sleeping_or_repeating() {
    let server = MockServer::start();
    let limited = MockResponse::empty(429).header("Retry-After", "127");
    server.expect_request(Expectation::post(UPLOAD).respond(limited));
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    assert!(matches!(events.last(), Some(Event::Error { message, .. })
        if message.contains(NAME) && message.contains("127 с")));
    assert!(!uncertain(&events));
    assert!(engine.take_attachment_draft().is_some());
    server.verify();
}

#[tokio::test]
async fn a_rate_limit_during_an_access_recheck_keeps_the_file_and_the_wait() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(&server, MockResponse::empty(403));
    for wait in ["3", "3", "300"] {
        check(
            &server,
            MockResponse::empty(429).header("Retry-After", wait),
        );
    }
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    let Some(Event::Error {
        message,
        rate_limit: Some(limit),
        ..
    }) = events.last()
    else {
        panic!("{events:?}");
    };
    assert_eq!(
        message,
        "Не удалось получить файл \"stored.pdf\" на сервисе. Проверьте доступ или загрузите файл снова."
    );
    assert_eq!(limit.filename.as_deref(), Some("stored.pdf"));
    assert_eq!(limit.wait, Some(Duration::from_secs(300)));
    assert!(
        engine.take_attachment_draft().unwrap().files[0]
            .uploaded()
            .is_some()
    );
    server.verify();
}

#[tokio::test]
async fn a_conversation_refusal_is_not_a_file_error_when_files_are_accessible() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(
        &server,
        MockResponse::api_error(
            403,
            "user_conversation_conflict",
            json!("different account"),
        ),
    );
    check(&server, MockResponse::json(200, &metadata(FILE, "ready")));
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    assert!(
        matches!(events.last(), Some(Event::Error { message, .. })
        if message.contains("different account")),
        "{events:?}"
    );
    assert!(!uncertain(&events));
    assert!(engine.take_attachment_draft().is_some());
    server.verify();
}

#[tokio::test]
async fn a_404_on_ordinary_tool_results_also_needs_confirmation() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(
        &server,
        call(
            echo(FILE, None),
            "mcp__syntax-checker__validate",
            &json!({}),
        ),
    );
    send(&server, missing());
    history(&server, MockResponse::json(200, &json!({"uuid":CHAT})));
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    let events = turn(&mut engine).await;
    assert!(matches!(events.last(), Some(Event::Error { .. })));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ResumeFailed { .. }))
    );
    assert!(engine.take_attachment_draft().is_none());
    server.verify();
}

#[tokio::test]
async fn a_plain_post_and_compaction_verify_a_404_in_a_chat_with_files() {
    let server = MockServer::start();
    upload(&server, "ready");
    create(&server);
    send(&server, answer(echo(FILE, None), "u"));
    budget(&server);
    let found = MockResponse::json(200, &json!({"uuid":CHAT}));
    let compact = format!("{CHATS}/{CHAT}/compact");
    server.expect_request(Expectation::post(&compact).respond(missing()));
    history(&server, found.clone());
    send(&server, missing());
    history(&server, found);
    plain(&server, Some("a"));
    let mut engine = start(&server, common::config());
    engine.submit_attachments(draft(ASK, &[NAME])).unwrap();
    turn(&mut engine).await;
    engine
        .ops
        .send(Op::Compact {
            instruction: String::new(),
        })
        .unwrap();
    assert!(matches!(
        turn(&mut engine).await.last(),
        Some(Event::Error { .. })
    ));
    input(&engine);
    assert!(matches!(
        turn(&mut engine).await.last(),
        Some(Event::Error { .. })
    ));
    input(&engine);
    assert!(matches!(
        turn(&mut engine).await.last(),
        Some(Event::TurnCompleted { .. })
    ));
    assert_eq!(server.received()[8].json()["parent_uuid"], "a");
    server.verify();
}
