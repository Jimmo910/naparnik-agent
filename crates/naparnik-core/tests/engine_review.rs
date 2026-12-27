//! A `/review` turn changes no files, whatever the mode and whatever is typed meanwhile; the next
//! turn is an ordinary one.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{FakeTool, Harness, Log, budget, config, policy, registry, result, tool_msg};
use naparnik_api::ToolStatus;
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::queue::Queued;
use naparnik_core::slash::{Command, parse};
use naparnik_testkit::{ScriptedBackend, SseBuilder};

const REFUSED: &str = "this is a /review turn, it changes no files: editing and MCP tools are \
     refused; report the problem instead";

fn calls_stream(user: &str, assistant: &str, parent: Option<&str>) -> SseBuilder {
    let calls = [
        ("c1", "edit_file", r#"{"path":"a.txt"}"#),
        ("c2", "mcp__disk__write", r#"{"path":"b.txt"}"#),
        ("c3", "run_command", r#"{"command":"git diff HEAD"}"#),
    ];
    SseBuilder::new()
        .user_echo(user, parent)
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "", &calls, "tool_calls", None)
}

fn answer(echo: &str, parent: &str, assistant: &str) -> SseBuilder {
    SseBuilder::new()
        .tool_message(echo, parent, "c1", "edit_file", "ok", None)
        .assistant_start(assistant, echo)
        .assistant_final(assistant, echo, "Готово.", &[], "stop", None)
}

#[tokio::test]
async fn a_review_turn_reads_and_runs_commands_but_changes_no_files() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream("u1", "a1", None))
        .expect_send(answer("t1", "a1", "a2"))
        .expect_send(calls_stream("u2", "a3", Some("a2")))
        .expect_send(answer("t2", "a3", "a4"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let tools = registry(vec![
        FakeTool::new("edit_file", Risk::Edit, &log),
        // A server may call its tool read-only; it is not trusted.
        FakeTool::new("mcp__disk__write", Risk::ReadOnly, &log),
        FakeTool::new("run_command", Risk::Execute, &log),
    ]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config()).await;

    let Some(Command::Prompt(message)) = parse("/review main") else {
        panic!("/review is not a command");
    };
    h.input(&message);
    let events = h.turn().await;
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, Event::ApprovalRequested { .. }))
    );
    assert_eq!(h.sent()[0], h.user(None, &message));
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![
                result("c1", ToolStatus::Rejected, Some(REFUSED)),
                result("c2", ToolStatus::Rejected, Some(REFUSED)),
                result("c3", ToolStatus::Ok, Some("run_command done git diff HEAD")),
            ]
        )
    );
    assert_eq!(
        log.lines(),
        [
            "start run_command git diff HEAD",
            "end run_command git diff HEAD"
        ]
    );

    h.input("исправь");
    h.turn().await;
    assert!(log.lines().contains(&"end edit_file a.txt".to_owned()));
    assert!(
        log.lines()
            .contains(&"end mcp__disk__write b.txt".to_owned())
    );
    h.finish().await;
}

/// "Fix it" typed during the review does not lift the ban: the turn is still the review's.
#[tokio::test]
async fn a_message_typed_during_a_review_does_not_allow_edits() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream("u1", "a1", None))
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "edit_file", "ok", None))
        .expect_send(calls_stream("u2", "a2", Some("t1")))
        .expect_send(answer("t2", "a2", "a3"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let tools = registry(vec![
        FakeTool::new("edit_file", Risk::Edit, &log),
        FakeTool::new("mcp__disk__write", Risk::ReadOnly, &log),
        FakeTool::new("run_command", Risk::Execute, &log),
    ]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config()).await;
    let Some(Command::Prompt(message)) = parse("/review") else {
        panic!("/review is not a command");
    };
    h.engine.queue.push(Queued::Message("исправь".to_owned()));
    h.input(&message);
    let events = h.turn().await;
    let told = |e: &Event| matches!(e, Event::UserMessage { text, .. } if text == "исправь");
    assert!(events.iter().any(told));
    let refused = |call| result(call, ToolStatus::Rejected, Some(REFUSED));
    let results = vec![
        refused("c1"),
        refused("c2"),
        result("c3", ToolStatus::Ok, Some("run_command done git diff HEAD")),
    ];
    assert_eq!(h.sent()[3], tool_msg("a2", results));
    assert!(!log.lines().iter().any(|line| line.contains(".txt")));
    h.finish().await;
}
