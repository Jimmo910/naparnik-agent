//! What the model is told about background commands that have ended ([`naparnik_core::background`]).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use common::{Harness, budget, config, policy, result, tool_msg};
use naparnik_api::{ApiError, ToolStatus};
use naparnik_core::background::{Background, Job};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Op, Risk};
use naparnik_core::queue::Queued;
use naparnik_core::rewind::{Place, Request};
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::{Value, json};

const NOTE: &str = "[Background command 1 (npm test) ended: exit code: 1]";

fn ended() -> Background {
    let background = Background::default();
    let job = Job::new("npm test", Instant::now());
    background.add(&job).unwrap();
    job.finish("exit code: 1");
    background
}

async fn start(script: ScriptedBackend, tools: ToolRegistry, background: &Background) -> Harness {
    let mut config = config();
    config.background = background.clone();
    Harness::start(script, tools, policy(PermissionMode::Ask), config).await
}

fn call(user: &str, assistant: &str) -> SseBuilder {
    let calls = [("c1", "read_file", r#"{"path":"a"}"#)];
    SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "", &calls, "tool_calls", None)
}

fn echo_and_answer(assistant: &str) -> SseBuilder {
    SseBuilder::new()
        .tool_message("t1", "a1", "c1", "read_file", "ok", None)
        .assistant_start(assistant, "t1")
        .assistant_final(assistant, "t1", "Готово.", &[], "stop", None)
}

/// A message that did not arrive says it again; one that did is the last.
#[tokio::test]
async fn the_next_message_that_arrives_names_the_ended_command() {
    let script = ScriptedBackend::new();
    script.expect_create("conv-1");
    script.expect_send_err(ApiError::Network {
        message: "нет сети".into(),
    });
    script
        .expect_send(SseBuilder::answer("u1", "a1", "Ясно."))
        .expect_send(SseBuilder::answer("u2", "a2", "Ясно."))
        .always_budget(Ok(budget()));
    let background = ended();
    let mut h = start(script, ToolRegistry::new(), &background).await;
    for text in ["раз", "два", "три"] {
        h.input(text);
        h.turn().await;
    }
    let sent = h.sent();
    assert_eq!(sent[0], h.user(None, &format!("{NOTE}\n\nраз")));
    assert_eq!(sent[1], h.user(None, &format!("{NOTE}\n\nдва")));
    assert_eq!(sent[2], h.user(Some("a1"), "три"));
    h.finish().await;
}

/// `read_file`, during whose run the background command ends.
struct Ends(Job);

#[async_trait]
impl Tool for Ends {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description: "d".into(),
            parameters: json!({"type": "object"}),
        }
    }
    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        Risk::ReadOnly
    }
    fn summary(&self, _: &Value, _: &ToolContext) -> String {
        String::new()
    }
    async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
        self.0.finish("exit code: 1");
        ToolOutput::ok("read")
    }
}

/// During a turn the next tool result names it, once; the screen gets the result alone. A preamble
/// that is due (here the first) names the commands still running.
#[tokio::test]
async fn the_next_tool_result_names_the_ended_command() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call("u1", "a1"))
        .expect_send(echo_and_answer("a2"))
        .expect_send(SseBuilder::answer("u2", "a3", "Ясно."))
        .always_budget(Ok(budget()));
    let background = Background::default();
    let job = Job::new("npm test", Instant::now());
    background.add(&job).unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(Ends(job))).unwrap();
    let mut h = start(script, tools, &background).await;
    h.input("вопрос");
    let events = h.turn().await;
    let shown = events.iter().find_map(|e| match e {
        Event::ToolCallFinished { output_preview, .. } => Some(output_preview.as_str()),
        _ => None,
    });
    assert_eq!(shown, Some("read"));
    h.input("ещё");
    h.turn().await;
    let sent = h.sent();
    let running = "Background commands running: 1 (npm test).\n\nвопрос";
    assert_eq!(sent[0], h.user(None, running));
    let content = format!("read\n\n{NOTE}");
    let results = vec![result("c1", ToolStatus::Ok, Some(&content))];
    assert_eq!(sent[1], tool_msg("a1", results));
    assert_eq!(sent[2], h.user(Some("a2"), "ещё"));
    h.finish().await;
}

/// With a message from the queue the end is named once too: in the result in front of it.
#[tokio::test]
async fn a_message_from_the_queue_does_not_name_the_command_again() {
    let results_only = SseBuilder::new().tool_message("t1", "a1", "c1", "read_file", "ok", None);
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call("u1", "a1"))
        .expect_send(results_only)
        .expect_send(SseBuilder::answer("u2", "a2", "Ясно."))
        .always_budget(Ok(budget()));
    let background = Background::default();
    let job = Job::new("npm test", Instant::now());
    background.add(&job).unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(Ends(job))).unwrap();
    let mut h = start(script, tools, &background).await;
    h.input("вопрос");
    h.engine.queue.push(Queued::Message("ещё одно".to_owned()));
    h.turn().await;
    let sent = h.sent();
    assert_eq!(sent.len(), 3);
    let text = |i: usize| serde_json::to_string(&sent[i]).unwrap();
    assert!(text(1).contains("Background command 1"), "{}", text(1));
    assert!(text(2).contains("ещё одно"), "{}", text(2));
    assert!(!text(2).contains("Background command"), "{}", text(2));
    h.finish().await;
}

/// A rewind leaves the commands running; the model that went back to before their start is told.
#[tokio::test]
async fn after_a_rewind_the_running_commands_are_named() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Ясно."))
        .expect_send(SseBuilder::answer("u2", "a2", "Ясно."))
        .always_budget(Ok(budget()));
    let background = Background::default();
    let mut h = start(script, ToolRegistry::new(), &background).await;
    h.input("раз");
    h.turn().await;
    let job = Job::new("npm test", Instant::now());
    background.add(&job).unwrap();
    h.send(Op::Rewind(Box::new(Request {
        message: 1,
        to: Some(Place {
            conversation: "conv-1".to_owned(),
            parent: Some("a1".to_owned()),
            preamble: false,
        }),
        files: Vec::new(),
    })));
    h.input("два");
    h.turn().await;
    assert!(!job.stop_token().is_cancelled());
    let sent = serde_json::to_string(&h.sent()[1]).unwrap();
    let running = "Background commands running: 1 (npm test).";
    assert!(sent.contains(running), "{sent}");
    h.finish().await;
}
