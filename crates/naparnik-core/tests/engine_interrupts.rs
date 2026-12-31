//! Interrupts (stream, slow tool, approval), pending calls closed before a new input, the round
//! limit.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{FakeTool, Harness, Log, budget, config, policy, registry, result, tool_msg};
use naparnik_api::{ApiError, ErrorKind, ToolStatus};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{ApprovalKind, CallStatus, Decision, Event, Op, Risk};
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

/// Refusals go to the model in English; the screen shows them in Russian.
const INTERRUPTED: &str = "Interrupted by the user";
const NOT_STARTED: &str = "The call was not run because the turn was interrupted";
const INTERRUPTED_SCREEN: &str = "Прервано пользователем";
const RETRY_WARNING: &str = "сервер не подтвердил приём результатов. Перед следующим сообщением \
                             Напарник отправит их ещё раз";
const AFTER_SLOW: &str = "It is unknown whether these calls ran. Check their effects before retrying.\n\
                          run_command \"slow\" (c1)\n\nдальше";

fn calls_stream(user: &str, assistant: &str, calls: &[(&str, &str, &str)]) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "", calls, "tool_calls", None)
}

fn tools(log: &Log) -> naparnik_core::tool::ToolRegistry {
    registry(vec![
        FakeTool::new("read_file", Risk::ReadOnly, log),
        FakeTool::new("edit_file", Risk::Edit, log),
        FakeTool::new("run_command", Risk::Execute, log).hanging(),
    ])
}

#[tokio::test]
async fn interrupt_when_idle_is_ignored_and_interrupt_during_the_stream_stops_it() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            ScriptedStream::sse(
                SseBuilder::new()
                    .user_echo("u1", None)
                    .assistant_start("a1", "u1")
                    .text("a1", "Думаю"),
            )
            .hang(),
        )
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(script, tools(&log), policy(PermissionMode::Ask), config()).await;

    // Idle: nothing happens.
    h.send(Op::Interrupt);
    h.input("раз");
    let events = h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    assert!(!events.contains(&Event::TurnInterrupted), "{events:?}");
    assert_eq!(h.script.open_streams(), 1);

    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events, [Event::TurnInterrupted]);
    assert_eq!(h.script.open_streams(), 0, "the stream is dropped");
    // No calls were pending: nothing is sent to close.
    assert_eq!(h.sent().len(), 1);

    // The program knows no later message: the next question is sent under the user echo, and the
    // service puts it behind what it kept.
    h.input("два");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(
        h.sent(),
        vec![h.user(None, "раз"), h.user(Some("u1"), "два")]
    );
    h.finish().await;
}

#[tokio::test]
async fn interrupt_during_a_slow_tool_cancels_it_and_closes_the_calls() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[
                ("c1", "read_file", r#"{"path":"a.txt"}"#),
                ("c2", "run_command", r#"{"command":"sleep 1000"}"#),
            ],
        ))
        .expect_send(
            SseBuilder::new()
                .tool_message(
                    "t1",
                    "a1",
                    "c1",
                    "read_file",
                    "ok",
                    Some("read_file done a.txt"),
                )
                .tool_message(
                    "t2",
                    "t1",
                    "c2",
                    "run_command",
                    "rejected",
                    Some(INTERRUPTED),
                ),
        )
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        tools(&log),
        policy(PermissionMode::FullAuto),
        config(),
    )
    .await;

    h.input("запусти");
    log.wait_for("start run_command sleep 1000").await;
    h.send(Op::Interrupt);
    let events = h.turn().await;

    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert!(events.contains(&Event::ToolCallFinished {
        call_id: "c2".into(),
        status: CallStatus::Rejected,
        output_preview: INTERRUPTED_SCREEN.into(),
        missing: false,
    }));
    let tokens = log.tokens();
    assert_eq!(tokens.len(), 1);
    assert!(tokens[0].is_cancelled(), "the tool's token is cancelled");
    // The finished read keeps its result; the interrupted command is rejected; no generation.
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![
                result("c1", ToolStatus::Ok, Some("read_file done a.txt")),
                result("c2", ToolStatus::Rejected, Some(INTERRUPTED)),
            ]
        )
        .without_generation()
    );

    // The leaf is the last echo of the closing message.
    h.input("дальше");
    h.turn().await;
    assert_eq!(h.sent()[2], h.user(Some("t2"), "дальше"));
    h.finish().await;
}

fn slow_command() -> ScriptedBackend {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "run_command", r#"{"command":"slow"}"#)],
        ))
        .always_budget(Ok(budget()));
    script
}

// The harness normally allows only ten seconds between events.
async fn timed_turn(h: &mut Harness, seconds: u64) -> Vec<Event> {
    let turn = async {
        let mut events = Vec::new();
        loop {
            let event = h.engine.events.recv().await.unwrap();
            let done = matches!(
                event,
                Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
            );
            events.push(event);
            if done {
                return events;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(seconds), turn)
        .await
        .expect("still waiting for the closing exchange")
}

async fn interrupt_command(script: ScriptedBackend, warning: &str) -> Harness {
    let log = Log::default();
    let mut config = config();
    // A conflict can leave the send waiting before it has a response stream.
    config.sleep = Arc::new(|_| Box::pin(std::future::pending::<()>()));
    let mut h = Harness::start(
        script,
        tools(&log),
        policy(PermissionMode::FullAuto),
        config,
    )
    .await;
    h.input("запусти");
    log.wait_for("start run_command slow").await;
    let started = tokio::time::Instant::now();
    h.send(Op::Interrupt);
    // One deadline across all events, even if the service echoed a result in between.
    let events = timed_turn(&mut h, 11).await;
    assert!(started.elapsed() >= Duration::from_secs(10));
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert!(events.contains(&Event::Warning {
        message: format!("{warning} (время ожидания истекло: запрос)"),
    }));
    assert_eq!(h.script.open_streams(), 0);
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result("c1", ToolStatus::Rejected, Some(INTERRUPTED))]
        )
        .without_generation()
    );
    h
}

#[tokio::test(start_paused = true)]
async fn a_tool_warning_reaches_the_screen_while_the_closing_stream_is_stalled() {
    let script = slow_command();
    script.expect_send(ScriptedStream::sse(SseBuilder::new()).hang());
    let log = Log::default();
    let mut h = Harness::start(
        script,
        tools(&log),
        policy(PermissionMode::FullAuto),
        config(),
    )
    .await;
    h.input("запусти");
    log.wait_for("start run_command slow").await;
    h.send(Op::Interrupt);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(h.sent()[1].no_generate);
    let warning = Event::Warning {
        message: "agent-1: патч применён не полностью".into(),
    };
    h.engine.tool_events.send(warning.clone()).unwrap();
    let received = h.until(|e| e == &warning);
    tokio::time::timeout(Duration::from_secs(5), received)
        .await
        .unwrap();
    assert_eq!(h.script.open_streams(), 1);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_stalled_closing_stream_cannot_hold_up_the_interrupt() {
    let script = slow_command();
    let echo = SseBuilder::new().tool_message(
        "t1",
        "a1",
        "c1",
        "run_command",
        "rejected",
        Some(INTERRUPTED),
    );
    script
        .expect_send(
            ScriptedStream::sse(echo)
                .delay(Duration::from_secs(6))
                .hang(),
        )
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let mut h = interrupt_command(
        script,
        "ответ сервера пришёл не полностью. Напарник не будет отправлять результаты повторно",
    )
    .await;
    h.input("дальше");
    h.turn().await;
    assert_eq!(h.sent()[2], h.user(Some("t1"), "дальше"));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_closing_deadline_after_headers_does_not_repeat_unacknowledged_results() {
    let script = slow_command();
    script
        .expect_send(ScriptedStream::new(Vec::<u8>::new()).hang())
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let mut h = interrupt_command(
        script,
        "ответ сервера пришёл не полностью. Напарник не будет отправлять результаты повторно",
    )
    .await;
    h.input("дальше");
    assert!(matches!(
        h.turn().await.last(),
        Some(Event::TurnCompleted { .. })
    ));
    assert_eq!(h.sent()[2], h.user(Some("a1"), AFTER_SLOW));
    h.finish().await;
}

fn busy(status: u16) -> ApiError {
    ApiError::Http {
        status,
        error_type: None,
        message: "busy".into(),
        retry_after: None,
    }
}

/// The edit finished, the command was stopped and the closing timed out before headers.
async fn interrupted_after_edit() -> Harness {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[
                ("edit-1", "edit_file", r#"{"path":"a.txt"}"#),
                ("cmd-2", "run_command", r#"{"command":"slow"}"#),
            ],
        ))
        .expect_send_err(busy(409))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut config = config();
    // The retry fits in the new input's deadline, but not in the interrupt's.
    config.sleep = Arc::new(|_| Box::pin(tokio::time::sleep(Duration::from_secs(11))));
    let mut h = Harness::start(
        script,
        tools(&log),
        policy(PermissionMode::FullAuto),
        config,
    )
    .await;
    h.input("запусти");
    log.wait_for("start run_command slow").await;
    h.send(Op::Interrupt);
    let events = timed_turn(&mut h, 11).await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert!(events.contains(&Event::Warning {
        message: format!("{RETRY_WARNING} (время ожидания истекло: запрос)"),
    }));
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![
                result("edit-1", ToolStatus::Ok, Some("edit_file done a.txt")),
                result("cmd-2", ToolStatus::Rejected, Some(INTERRUPTED)),
            ]
        )
        .without_generation()
    );
    h
}

#[tokio::test(start_paused = true)]
async fn account_refusals_keep_the_edit_without_suggesting_a_new_conversation() {
    let mut h = interrupted_after_edit().await;
    for (status, kind) in [
        (401, None),
        (402, None),
        (403, None),
        (400, Some("no_active_tariff")),
        (400, Some("budget_exceeded")),
        (400, Some("access_denied")),
        (400, Some("invalid_token")),
    ] {
        h.script.expect_send_err(ApiError::Http {
            status,
            error_type: kind.map(str::to_owned),
            message: "refused".into(),
            retry_after: None,
        });
        h.input("дальше");
        let events = h.turn().await;
        assert!(matches!(events.last(), Some(Event::Error { .. })));
        assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
            if message.contains("не отправлено") && !message.contains("/new") && !message.contains("/rewind"))));
        let sent = h.sent();
        assert_eq!(sent.last(), Some(&sent[1]));
    }
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn busy_retries_keep_the_edit_until_the_closing_gets_headers() {
    let mut h = interrupted_after_edit().await;
    h.script
        .expect_send_err(busy(409))
        .expect_send_err(busy(409))
        // The backend returns the last 423 after its own retries.
        .expect_send_err(busy(423))
        .expect_send_err(busy(503))
        .expect_send(ScriptedStream::new(Vec::<u8>::new()).hang())
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    for (kind, count) in [
        (ErrorKind::Conflict, 4),
        (ErrorKind::Other, 5),
        (ErrorKind::Server, 6),
    ] {
        h.input("ещё");
        let events = timed_turn(&mut h, 12).await;
        assert!(matches!(events.last(), Some(Event::Error { kind: k, .. }) if *k == kind));
        assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
            if message.contains("не отправлено") && message.contains("/new") && message.contains("/rewind"))));
        let sent = h.sent();
        assert_eq!(sent.len(), count);
        assert!(sent[2..].iter().all(|m| m == &sent[1]));
    }
    h.input("повтори");
    let started = tokio::time::Instant::now();
    let events = timed_turn(&mut h, 91).await;
    assert!(matches!(
        events.last(),
        Some(Event::Error {
            kind: ErrorKind::Timeout,
            ..
        })
    ));
    assert!(started.elapsed() >= Duration::from_secs(90));
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("edit-1") && message.contains("cmd-2"))));
    let sent = h.sent();
    assert_eq!(sent[6], sent[1]);
    assert_eq!(h.script.open_streams(), 0);
    h.input("дальше");
    assert!(matches!(
        h.turn().await.last(),
        Some(Event::TurnCompleted { .. })
    ));
    let sent = h.sent();
    assert_eq!(sent.len(), 8);
    assert_eq!(sent[7].parent_uuid.as_deref(), Some("a1"));
    let naparnik_api::OutgoingContent::Text(text) = &sent[7].content else {
        panic!("expected the question");
    };
    assert!(text.contains("edit_file") && text.contains("edit-1"));
    assert!(text.contains("unknown whether") && text.contains("run_command \"slow\" (cmd-2)"));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_permanent_refusal_allows_the_question_with_the_edit_note() {
    for status in [410, 413, 424] {
        let mut h = interrupted_after_edit().await;
        h.script
            .expect_send_err(ApiError::from_http_body(status, b"refused"))
            .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
        h.input("дальше");
        let events = h.turn().await;
        assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
        assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
            if message.contains(&status.to_string()))));
        let sent = h.sent();
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[2], sent[1]);
        assert_eq!(sent[3].parent_uuid.as_deref(), Some("a1"));
        let naparnik_api::OutgoingContent::Text(text) = &sent[3].content else {
            panic!("expected the question");
        };
        assert!(text.contains("edit_file") && text.contains("a.txt") && text.contains("edit-1"));
        assert!(text.contains("unknown whether") && text.contains("cmd-2"));
        assert!(text.ends_with("дальше"));
        h.finish().await;
    }
}

#[tokio::test(start_paused = true)]
async fn validation_after_a_deadline_distinguishes_finished_and_interrupted_calls() {
    let mut h = interrupted_after_edit().await;
    h.script
        .expect_send_err(ApiError::Http {
            status: 422,
            error_type: Some("validation".into()),
            message: "invalid result".into(),
            retry_after: None,
        })
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    h.input("дальше");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Warning { message } if message.contains("invalid result")))
    );
    let sent = h.sent();
    assert_eq!(sent[2], sent[1]);
    let naparnik_api::OutgoingContent::Text(text) = &sent[3].content else {
        panic!("expected a question");
    };
    let (ran, uncertain) = text.split_once("It is unknown whether").unwrap();
    assert!(ran.contains("ran") && ran.contains("edit-1") && !ran.contains("cmd-2"));
    assert!(uncertain.contains("cmd-2") && !uncertain.contains("edit-1"));
    assert!(text.ends_with("дальше"));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_closing_rejected_after_a_timeout_does_not_block_new_input() {
    let script = slow_command();
    script
        .expect_send_err(ApiError::Http {
            status: 409,
            error_type: Some("conflict".into()),
            message: "busy".into(),
            retry_after: None,
        })
        .expect_send_err(ApiError::Http {
            status: 400,
            error_type: None,
            message: "already closed".into(),
            retry_after: None,
        })
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let mut h = interrupt_command(script, RETRY_WARNING).await;
    h.input("дальше");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let warning = "сервер не принял результаты. Возможно, вызовы уже закрыты. Напарник больше не \
                   будет отправлять эти результаты (ошибка сервера (HTTP 400): already closed) \
                   Сервис не подтвердил результаты вызовов run_command (c1). Перед повтором \
                   проверьте, что уже изменилось.";
    assert!(events.contains(&Event::Warning {
        message: warning.into(),
    }));
    let sent = h.sent();
    assert_eq!(sent[2], sent[1], "retry with the same results");
    assert_eq!(sent[3], h.user(Some("a1"), AFTER_SLOW));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_stalled_retry_before_new_input_still_has_a_deadline() {
    let script = slow_command();
    let conflict = ApiError::Http {
        status: 409,
        error_type: Some("conflict".into()),
        message: "busy".into(),
        retry_after: None,
    };
    script
        .expect_send_err(conflict.clone())
        .expect_send_err(conflict);
    let mut h = interrupt_command(script, RETRY_WARNING).await;
    let started = tokio::time::Instant::now();
    h.input("дальше");
    let events = timed_turn(&mut h, 91).await;
    assert!(matches!(
        events.last(),
        Some(Event::Error {
            kind: ErrorKind::Timeout,
            ..
        })
    ));
    assert!(started.elapsed() >= Duration::from_secs(90));
    assert_eq!(h.sent().len(), 3);
    h.finish().await;
}

#[tokio::test]
async fn interrupt_while_waiting_for_an_approval_closes_the_calls() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(SseBuilder::new().tool_message(
            "t1",
            "a1",
            "c1",
            "edit_file",
            "rejected",
            Some(NOT_STARTED),
        ))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(script, tools(&log), policy(PermissionMode::Ask), config()).await;

    h.input("поправь");
    h.until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result("c1", ToolStatus::Rejected, Some(NOT_STARTED))]
        )
        .without_generation()
    );
    assert!(log.lines().is_empty());
    h.finish().await;
}

fn slow_rejection(uuid: &str, parent: &str, call: &str) -> ScriptedStream {
    let echo = SseBuilder::new().tool_message(uuid, parent, call, "read_file", "rejected", None);
    ScriptedStream::sse(echo).delay(Duration::from_secs(20))
}

async fn closing_before_input(op: Op, log: &Log) -> Harness {
    use naparnik_core::config::AgentConsent;

    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            calls_stream("u1", "a1", &[("c1", "read_file", r#"{"path":"a.txt"}"#)])
                .error("internal", "failed"),
        )
        .expect_send(slow_rejection("t1", "a1", "c1"))
        .always_budget(Ok(budget()));
    let tools = registry(vec![
        FakeTool::new("read_file", Risk::ReadOnly, log),
        FakeTool::new("run_agent", Risk::Execute, log),
    ]);
    let policy = policy(PermissionMode::Ask).with_agents(Some(AgentConsent::WithoutSandbox));
    let mut h = Harness::start(script, tools, policy, config()).await;
    h.input("раз");
    assert!(matches!(h.turn().await.last(), Some(Event::Error { .. })));
    h.input("новый вопрос");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(h.sent()[1].no_generate);
    assert_eq!(h.script.open_streams(), 1);
    h.send(op);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.script.open_streams(), 1);
    h
}

#[tokio::test(start_paused = true)]
async fn interrupt_during_closing_stops_the_turn_before_input() {
    let log = Log::default();
    let mut h = closing_before_input(Op::Interrupt, &log).await;
    let events = timed_turn(&mut h, 30).await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert_eq!(h.sent().len(), 2);
    assert!(log.lines().is_empty());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_closing_stops_the_turn_before_input() {
    let log = Log::default();
    let mut h = closing_before_input(Op::Shutdown, &log).await;
    let events = timed_turn(&mut h, 30).await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert_eq!(h.sent().len(), 2);
    assert!(log.lines().is_empty());
    tokio::time::timeout(Duration::from_secs(5), &mut h.engine.task)
        .await
        .unwrap()
        .unwrap();
    h.script.verify();
}

#[tokio::test(start_paused = true)]
async fn agents_ask_during_closing_applies_to_the_first_start() {
    use naparnik_core::protocol::AgentQuestion;

    let log = Log::default();
    let mut h = closing_before_input(Op::AgentsAsk, &log).await;
    h.script
        .expect_send(calls_stream(
            "u2",
            "a2",
            &[("c2", "run_agent", r#"{"command":"check"}"#)],
        ))
        .expect_send(SseBuilder::new().tool_message(
            "t2",
            "a2",
            "c2",
            "run_agent",
            "rejected",
            Some(NOT_STARTED),
        ));
    tokio::time::sleep(Duration::from_secs(20)).await;
    let events = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    assert!(matches!(
        events.last(),
        Some(Event::ApprovalRequested {
            agent: Some(AgentQuestion::Start { .. }),
            ..
        })
    ));
    h.send(Op::Interrupt);
    assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
    assert!(log.lines().is_empty());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn pending_calls_are_closed_before_a_new_input() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        // The service reports an error after the calls. A mere network cut here would
        // leave a complete tool_calls answer and the engine would run the calls.
        .expect_send(
            calls_stream("u1", "a1", &[("c1", "read_file", r#"{"path":"a.txt"}"#)])
                .error("internal", "failed"),
        )
        .expect_send(slow_rejection("t1", "a1", "c1"))
        .expect_send(
            SseBuilder::new()
                .user_echo("u2", Some("t1"))
                .assistant_start("a2", "u2")
                .assistant_final("a2", "u2", "Ок.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(script, tools(&log), policy(PermissionMode::Ask), config()).await;

    h.input("раз");
    let events = h.turn().await;
    assert!(matches!(
        events.last(),
        Some(Event::Error {
            kind: ErrorKind::Server,
            ..
        })
    ));
    assert!(log.lines().is_empty(), "the calls did not run");

    h.input("новый вопрос");
    let events = timed_turn(&mut h, 30).await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let sent = h.sent();
    assert_eq!(sent.len(), 3);
    assert_eq!(
        sent[1],
        tool_msg(
            "a1",
            vec![result(
                "c1",
                ToolStatus::Rejected,
                Some("The call was not run: the user sent a new message")
            )]
        )
        .without_generation()
    );
    assert_eq!(sent[2], h.user(Some("t1"), "новый вопрос"));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn round_limit_asks_to_continue_and_deny_closes_the_calls() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "read_file", r#"{"path":"a"}"#)],
        ))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", "read_file", "ok", None)
                .assistant_start("a2", "t1")
                .assistant_final(
                    "a2",
                    "t1",
                    "",
                    &[("c2", "read_file", r#"{"path":"b"}"#)],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(slow_rejection("t2", "a2", "c2"))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.max_rounds_per_turn = 1;
    let log = Log::default();
    let mut h = Harness::start(script, tools(&log), policy(PermissionMode::Ask), config).await;

    h.input("читай");
    let events = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    assert_eq!(
        events.last(),
        Some(&Event::ApprovalRequested {
            request_id: 1,
            call_id: None,
            kind: ApprovalKind::ContinueTurn,
            summary: "1".into(),
            risk: None,
            reason: Some("достигнут предел раундов за ход (1)".into()),
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        })
    );
    h.send(Op::Approval {
        request_id: 1,
        decision: Decision::Deny { comment: None },
    });
    let events = timed_turn(&mut h, 30).await;

    assert_eq!(
        h.sent()[2],
        tool_msg(
            "a2",
            vec![result(
                "c2",
                ToolStatus::Rejected,
                Some("Turn stopped: the limit of rounds per turn was reached and the user did not allow going on")
            )]
        )
        .without_generation()
    );
    assert_eq!(log.lines(), ["start read_file a", "end read_file a"]);
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            last_message_uuid: Some("t2".into()),
            denied_calls: 0,
            executed_calls: 1,
            stopped_by_user: true,
        })
    );
    h.finish().await;
}

#[tokio::test]
async fn round_limit_allow_continues_the_turn() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "read_file", r#"{"path":"a"}"#)],
        ))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", "read_file", "ok", None)
                .assistant_start("a2", "t1")
                .assistant_final(
                    "a2",
                    "t1",
                    "",
                    &[("c2", "read_file", r#"{"path":"b"}"#)],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(
            SseBuilder::new()
                .tool_message("t2", "a2", "c2", "read_file", "ok", None)
                .assistant_start("a3", "t2")
                .assistant_final("a3", "t2", "Всё.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let mut config = config();
    config.max_rounds_per_turn = 1;
    let log = Log::default();
    let mut h = Harness::start(script, tools(&log), policy(PermissionMode::Ask), config).await;

    h.input("читай");
    let events = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Allow,
    });
    let events = h.turn().await;
    assert_eq!(
        h.sent()[2],
        tool_msg(
            "a2",
            vec![result("c2", ToolStatus::Ok, Some("read_file done b"))]
        )
    );
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            executed_calls: 2,
            ..
        })
    ));
    h.finish().await;
}

#[tokio::test]
async fn interrupt_during_a_slow_preview_stops_the_turn_at_once() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(SseBuilder::new().tool_message(
            "t1",
            "a1",
            "c1",
            "edit_file",
            "rejected",
            Some(NOT_STARTED),
        ))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let mut tool = FakeTool::new("edit_file", Risk::Edit, &log).with_preview("diff");
    tool.preview_gate = Some(std::sync::Arc::new(std::sync::Mutex::new(gate)));
    let mut h = Harness::start(
        script,
        registry(vec![tool]),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("поправь");
    h.until(|e| matches!(e, Event::ToolCallStarted { .. }))
        .await;
    // The preview blocks for up to 10 s; the interrupt must not wait for it.
    h.send(Op::Interrupt);
    let events = tokio::time::timeout(std::time::Duration::from_secs(3), h.turn())
        .await
        .expect("the interrupt waited for the preview");
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequested { .. })),
        "{events:?}"
    );
    drop(release);
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result("c1", ToolStatus::Rejected, Some(NOT_STARTED))]
        )
        .without_generation()
    );
    h.finish().await;
}
