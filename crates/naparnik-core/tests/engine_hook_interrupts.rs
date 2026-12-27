//! Interrupts after the tool or the model has already answered.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::{FakeTool, Harness, Log, config, policy, registry, result, tool_msg};
use naparnik_api::{ApiError, ApiKey, ClientBuilder, ErrorKind, ToolStatus};
use naparnik_core::background::Job;
use naparnik_core::config::{HookEvent, PermissionMode};
use naparnik_core::engine::{BUDGET_TIMEOUT, Engine, EngineConfig};
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::protocol::{CallStatus, Event, Op, Risk};
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{Expectation, MockResponse, MockServer, ScriptedBackend, SseBuilder};
use serde_json::{Value, json};

struct WaitingHook(HookEvent);

#[async_trait]
impl HookRunner for WaitingHook {
    fn wants(&self, event: HookEvent, _: Option<&str>) -> bool {
        event == self.0
    }

    async fn run(&self, _: HookCall, ctx: &ToolContext) -> HookAnswer {
        ctx.emit(Event::Notice {
            message: "hook started".into(),
        });
        std::future::pending().await
    }
}

fn with_hook(event: HookEvent) -> EngineConfig {
    let mut config = config();
    config.hooks = Some(Arc::new(WaitingHook(event)));
    config
}

async fn interrupt_hook(h: &mut Harness) -> Vec<Event> {
    h.input("start");
    h.until(|e| matches!(e, Event::Notice { message } if message == "hook started"))
        .await;
    h.send(Op::Interrupt);
    h.turn().await
}

#[tokio::test]
async fn interrupting_turn_end_skips_the_budget_and_reports_an_interrupt() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "done"));
    let mut h = Harness::start(
        script,
        ToolRegistry::new(),
        policy(PermissionMode::Ask),
        with_hook(HookEvent::TurnEnd),
    )
    .await;
    let events = interrupt_hook(&mut h).await;
    assert!(matches!(
        events.as_slice(),
        [Event::Status { .. }, Event::TurnInterrupted]
    ));
    h.finish().await;
}

#[tokio::test]
async fn interrupting_turn_end_keeps_the_api_error() {
    let script = ScriptedBackend::new();
    script.expect_create_err(ApiError::Network {
        message: "offline".into(),
    });
    let mut h = Harness::start(
        script,
        ToolRegistry::new(),
        policy(PermissionMode::Ask),
        with_hook(HookEvent::TurnEnd),
    )
    .await;
    let events = interrupt_hook(&mut h).await;
    assert!(matches!(
        events.as_slice(),
        [Event::Error {
            kind: ErrorKind::Network,
            ..
        }]
    ));
    h.finish().await;
}

#[tokio::test]
async fn interrupting_the_final_budget_request_stops_both_main_and_side_turns() {
    let server = MockServer::start();
    let conversations = "/public/v1/conversations";
    let id = "00000000-0000-4000-8000-000000000001";
    server.expect_request(
        Expectation::post(conversations).respond(MockResponse::json(200, &json!({"uuid": id}))),
    );
    let client = ClientBuilder::new(ApiKey::parse("test-key-000000").unwrap())
        .base_url(server.url())
        .build()
        .unwrap();
    let mut engine = Engine::spawn(
        Arc::new(client),
        ToolRegistry::new(),
        policy(PermissionMode::Ask),
        config(),
    );
    for (op, user, answer) in [
        (Op::UserInput { text: "one".into() }, "u1", "a1"),
        (Op::Btw { text: "two".into() }, "u2", "a2"),
    ] {
        let requests = server.received().len();
        let reply = SseBuilder::answer(user, answer, "done").into_bytes();
        server
            .expect_request(
                Expectation::post(&format!("{conversations}/{id}/messages"))
                    .respond(MockResponse::sse(reply)),
            )
            .expect_request(
                Expectation::get("/public/v1/budget")
                    .respond(MockResponse::empty(500).delay(BUDGET_TIMEOUT * 2)),
            );
        engine.ops.send(op).unwrap();
        tokio::time::timeout(BUDGET_TIMEOUT, async {
            loop {
                let seen = server.received();
                if seen.len() > requests
                    && seen.last().is_some_and(|r| r.path == "/public/v1/budget")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            engine.ops.send(Op::Interrupt).unwrap();
            while !matches!(engine.events.recv().await.unwrap(), Event::Status { .. }) {}
            assert_eq!(engine.events.recv().await, Some(Event::TurnInterrupted));
        })
        .await
        .expect("the budget request or the interrupt timed out");
    }
    engine.ops.send(Op::Shutdown).unwrap();
    engine.task.await.unwrap();
    server.verify();
}

async fn check_closing(
    tools: ToolRegistry,
    config: EngineConfig,
    name: &str,
    args: &str,
    out: &str,
) {
    let script = ScriptedBackend::new();
    let calls = [("c1", name, args)];
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
        )
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", name, "ok", Some(out)));
    let mut h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config).await;
    let events = interrupt_hook(&mut h).await;
    assert_eq!(
        h.sent()[1],
        tool_msg("a1", vec![result("c1", ToolStatus::Ok, Some(out))]).without_generation()
    );
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    let finished: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, Event::ToolCallFinished { .. }))
        .collect();
    assert_eq!(
        finished,
        [&Event::ToolCallFinished {
            call_id: "c1".into(),
            status: CallStatus::Ok,
            output_preview: out.into(),
            missing: false,
        }]
    );
    h.finish().await;
}

#[tokio::test]
async fn interrupting_after_tool_keeps_the_completed_command() {
    let tool = FakeTool::new("run_command", Risk::Execute, &Log::default());
    check_closing(
        registry(vec![tool]),
        with_hook(HookEvent::AfterTool),
        "run_command",
        r#"{"command":"echo out"}"#,
        "run_command done echo out",
    )
    .await;
}

struct ReadJob(Job);

#[async_trait]
impl Tool for ReadJob {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "command_output".into(),
            description: "read a job".into(),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, _: &Value, _: &ToolContext) -> String {
        "read a job".into()
    }

    async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
        let new = self.0.take_output();
        ToolOutput::ok(format!("{}\n{}", new.end.unwrap_or_default(), new.text))
    }
}

#[tokio::test]
async fn interrupting_after_tool_keeps_the_output_taken_from_an_ended_job() {
    let config = with_hook(HookEvent::AfterTool);
    let job = Job::new("check", Instant::now());
    config.background.add(&job).unwrap();
    job.push("failed check");
    job.finish("exit code: 1");
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ReadJob(job.clone()))).unwrap();
    check_closing(
        tools,
        config,
        "command_output",
        r#"{"id":1}"#,
        "exit code: 1\nfailed check",
    )
    .await;
    assert!(job.take_output().text.is_empty());
}
