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
const INTERRUPTED_SCREEN: &str = "Прервано пользователем";
const RETRY_WARNING: &str = "сервер не подтвердил приём результатов. Перед следующим сообщением \
                             Напарник отправит их ещё раз";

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
async fn a_closing_rejected_after_a_timeout_does_not_block_new_input() {
    let script = slow_command();
    script
        .expect_send_err(ApiError::Http {
            status: 409,
            error_type: Some("conflict".into()),
            message: "busy".into(),
        })
        .expect_send_err(ApiError::Http {
            status: 400,
            error_type: None,
            message: "already closed".into(),
        })
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let mut h = interrupt_command(script, RETRY_WARNING).await;
    h.input("дальше");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let warning = "сервер не принял результаты. Возможно, вызовы уже закрыты. Напарник больше не \
                   будет отправлять эти результаты (ошибка сервера (HTTP 400): already closed)";
    assert!(events.contains(&Event::Warning {
        message: warning.into(),
    }));
    let sent = h.sent();
    assert_eq!(sent[2], sent[1], "retry with the same results");
    assert_eq!(sent[3], h.user(Some("a1"), "дальше"));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn a_stalled_retry_before_new_input_still_has_a_deadline() {
    let script = slow_command();
    let conflict = ApiError::Http {
        status: 409,
        error_type: Some("conflict".into()),
        message: "busy".into(),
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
            Some(INTERRUPTED),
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
            vec![result("c1", ToolStatus::Rejected, Some(INTERRUPTED))]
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

#[tokio::test(start_paused = true)]
async fn pending_calls_are_closed_before_a_new_input() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        // The connection breaks right after the assistant message: its calls stay unanswered
        // on the leaf and nothing was computed for them.
        .expect_send(
            ScriptedStream::sse(calls_stream(
                "u1",
                "a1",
                &[("c1", "read_file", r#"{"path":"a.txt"}"#)],
            ))
            .cut_after(3),
        )
        .expect_get_conversation(Ok(()))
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
    assert!(matches!(events.last(), Some(Event::Error { .. })));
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
            Some(INTERRUPTED),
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
    h.finish().await;
}
