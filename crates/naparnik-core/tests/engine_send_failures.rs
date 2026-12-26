//! Failures around sending tool results and the interrupt path: results computed before a failed
//! send survive it, a failed close after an interrupt, an interrupt after a server call was
//! `accepted`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{FakeTool, Harness, Log, budget, config, policy, registry, result, tool_msg};
use naparnik_api::{ApiError, ToolStatus};
use naparnik_core::config::{PermissionMode, ServerToolsSettings};
use naparnik_core::protocol::{Event, Op, Risk};
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

const INTERRUPTED: &str = "Interrupted by the user";

fn calls_stream(user: &str, assistant: &str, calls: &[(&str, &str, &str)]) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "", calls, "tool_calls", None)
}

/// A user echo hung on `parent`, then a plain answer.
fn answer_under(user: &str, parent: &str, assistant: &str) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, Some(parent))
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "Ок.", &[], "stop", None)
}

fn server_error() -> ApiError {
    ApiError::Http {
        status: 500,
        error_type: Some("internal".into()),
        message: "сбой сервера".into(),
    }
}

fn tools(log: &Log) -> naparnik_core::tool::ToolRegistry {
    registry(vec![
        FakeTool::new("read_file", Risk::ReadOnly, log),
        FakeTool::new("edit_file", Risk::Edit, log),
        FakeTool::new("run_command", Risk::Execute, log).hanging(),
    ])
}

#[tokio::test]
async fn results_computed_before_a_failed_send_go_with_the_next_input() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send_err(server_error())
        .expect_send(SseBuilder::new().tool_message(
            "t1",
            "a1",
            "c1",
            "edit_file",
            "ok",
            Some("edit_file done a.txt"),
        ))
        .expect_send(answer_under("u2", "t1", "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        tools(&log),
        policy(PermissionMode::FullAuto),
        config(),
    )
    .await;

    h.input("поправь");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::Error { .. })),
        "{events:?}"
    );
    assert_eq!(
        log.lines(),
        ["start edit_file a.txt", "end edit_file a.txt"]
    );

    h.input("дальше");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    // The edit is not run again and is not reported as refused.
    assert_eq!(log.lines().len(), 2);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ToolCallFinished { .. })),
        "{events:?}"
    );
    let done = tool_msg(
        "a1",
        vec![result("c1", ToolStatus::Ok, Some("edit_file done a.txt"))],
    );
    let sent = h.sent();
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[1], done);
    // The real result, not `rejected`, closes the call before the question.
    assert_eq!(sent[2], done.without_generation());
    assert_eq!(sent[3], h.user(Some("t1"), "дальше"));
    h.finish().await;
}

#[tokio::test]
async fn refused_results_are_named_in_the_question_until_it_gets_through() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("edit-9", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send_err(server_error())
        .expect_send_err(ApiError::Http {
            status: 400,
            error_type: None,
            message: "invalid result".into(),
        })
        .expect_send_err(server_error())
        .expect_send(answer_under("u2", "a1", "a2"))
        .expect_send(answer_under("u3", "a2", "a3"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        tools(&log),
        policy(PermissionMode::FullAuto),
        config(),
    )
    .await;
    for input in ["поправь", "дальше", "дальше", "ещё"] {
        h.input(input);
        h.turn().await;
    }
    let sent = h.sent();
    assert_eq!(sent[3], sent[4]);
    let naparnik_api::OutgoingContent::Text(text) = &sent[4].content else {
        panic!("expected a question");
    };
    assert!(text.contains("ran") && text.contains("edit-9") && text.ends_with("дальше"));
    assert!(text.contains("may not have reached you"));
    assert!(text.find("edit_file").unwrap() < text.find("a.txt").unwrap());
    assert!(text.find("a.txt").unwrap() < text.find("edit-9").unwrap());
    assert_eq!(sent[5], h.user(Some("a2"), "ещё"));
    assert_eq!(log.lines().len(), 2);
    h.finish().await;
}

#[tokio::test]
async fn a_cut_closing_is_not_repeated_and_names_the_command_that_ran() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("cmd-1", "run_command", r#"{"command":"echo demo"}"#)],
        ))
        .expect_send_err(server_error())
        .expect_send(ScriptedStream::sse(SseBuilder::new()).cut_after(0))
        .expect_send(answer_under("u2", "a1", "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let command = FakeTool::new("run_command", Risk::Execute, &log);
    let mut h = Harness::start(
        script,
        registry(vec![command]),
        policy(PermissionMode::FullAuto),
        config(),
    )
    .await;
    h.input("запусти");
    h.turn().await;
    h.input("раз");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::Error { .. })));
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("cmd-1") && !message.contains("/new"))));
    h.input("два");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let sent = h.sent();
    assert_eq!(sent.len(), 4);
    let naparnik_api::OutgoingContent::Text(text) = &sent[3].content else {
        panic!("expected the question");
    };
    assert!(text.contains("run_command") && text.contains("echo demo") && text.contains("cmd-1"));
    assert_eq!(log.lines().len(), 2);
    h.finish().await;
}

#[tokio::test]
async fn failed_close_after_an_interrupt_is_a_warning_and_one_turn_interrupted() {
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
        // Closing the calls after the interrupt fails.
        .expect_send_err(server_error())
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
        .expect_send(answer_under("u2", "t2", "a2"))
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
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");
    let warnings: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            Event::Warning { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{events:?}");
    assert!(warnings[0].contains("сбой сервера"), "{warnings:?}");

    // Exactly one terminal event: the next turn starts with its own events.
    h.input("дальше");
    let events = h.turn().await;
    assert_eq!(
        events[..2],
        [
            Event::TurnStarted,
            Event::UserMessage {
                text: "дальше".into()
            }
        ],
        "{events:?}"
    );
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    // The close is repeated with the same results before the question.
    let closing = tool_msg(
        "a1",
        vec![
            result("c1", ToolStatus::Ok, Some("read_file done a.txt")),
            result("c2", ToolStatus::Rejected, Some(INTERRUPTED)),
        ],
    )
    .without_generation();
    let sent = h.sent();
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[1], closing);
    assert_eq!(sent[2], closing);
    assert_eq!(sent[3], h.user(Some("t2"), "дальше"));
    h.finish().await;
}

/// The server keeps running an `accepted` server tool after the stream is dropped and stores its
/// result under the assistant message; the next question sent with the assistant message as
/// parent is re-parented under that result (live probe 18.12). So nothing is closed: the question
/// goes under the assistant uuid and the leaf comes from the echo.
#[tokio::test]
async fn interrupt_after_an_accepted_server_call_sends_no_closing_message() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream("u1", "a1", &[("s1", "srv", "{}")]))
        .expect_send(ScriptedStream::sse(SseBuilder::new().progress("s1", "srv")).hang())
        // The echo hangs on the server's tool result `r1`, not on `a1`.
        .expect_send(
            ScriptedStream::sse(
                SseBuilder::new()
                    .user_echo("u2", Some("r1"))
                    .assistant_start("a2", "u2")
                    .text("a2", "Думаю"),
            )
            .hang(),
        )
        .expect_send(answer_under("u3", "u2", "a3"))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.server_tools = ServerToolsSettings {
        auto_accept: vec!["srv".into()],
        max_auto_accept_in_row: 5,
        always_ask: false,
    };
    let log = Log::default();
    let mut h = Harness::start(script, tools(&log), policy(PermissionMode::Ask), config).await;

    h.input("проверь");
    h.until(|e| matches!(e, Event::ServerToolProgress { .. }))
        .await;
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");

    h.input("дальше");
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");

    h.input("ещё");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    assert_eq!(
        h.sent(),
        vec![
            h.user(None, "проверь"),
            tool_msg("a1", vec![result("s1", ToolStatus::Accepted, None)]),
            h.user(Some("a1"), "дальше"),
            h.user(Some("u2"), "ещё"),
        ]
    );
    h.finish().await;
}
