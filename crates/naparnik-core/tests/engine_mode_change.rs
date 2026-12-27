//! Permission modes during a turn.

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::{Harness, Log, budget, config, policy, result, tool_msg};
use naparnik_api::ToolStatus;
use naparnik_core::config::{HookEvent, PermissionMode};
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::protocol::{Decision, Event, Op, Risk};
use naparnik_core::refusal::DenyReason;
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::{Value, json};
use tokio::sync::Notify;

struct Step {
    name: &'static str,
    risk: Risk,
    log: Log,
    gate: Option<Arc<Notify>>,
}

#[async_trait]
impl Tool for Step {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.into(),
            description: self.name.into(),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        self.risk
    }

    fn paths(&self, _: &Value, _: &ToolContext) -> Vec<PathAccess> {
        match self.risk {
            Risk::Edit => vec![PathAccess::Write("draft.txt".into())],
            _ => Vec::new(),
        }
    }

    fn summary(&self, _: &Value, _: &ToolContext) -> String {
        self.name.into()
    }

    async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
        self.log.push(self.name.into());
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        ToolOutput::ok(self.name)
    }
}

struct Hooks(Log);

#[async_trait]
impl HookRunner for Hooks {
    fn wants(&self, event: HookEvent, tool: Option<&str>) -> bool {
        tool != Some("first") && matches!(event, HookEvent::BeforeTool | HookEvent::AfterTool)
    }

    async fn run(&self, call: HookCall, _: &ToolContext) -> HookAnswer {
        self.0.push(call.event.name().into());
        HookAnswer::default()
    }
}

async fn change(
    from: PermissionMode,
    to: PermissionMode,
    first: Risk,
    second: Risk,
    hooks: bool,
) -> (Harness, Log) {
    let name = if second == Risk::Edit {
        "write_file"
    } else {
        "run_command"
    };
    let calls = [("c1", "first", "{}"), ("c2", name, "{}")];
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
        )
        .expect_send(
            SseBuilder::new()
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Done.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let log = Log::default();
    let gate = Arc::new(Notify::new());
    let mut tools = ToolRegistry::new();
    for (name, risk, gate) in [
        ("first", first, Some(Arc::clone(&gate))),
        (name, second, None),
    ] {
        tools
            .register(Arc::new(Step {
                name,
                risk,
                log: log.clone(),
                gate,
            }))
            .unwrap();
    }
    let mut config = config();
    if hooks {
        config.hooks = Some(Arc::new(Hooks(log.clone())));
    }
    let h = Harness::start(script, tools, policy(from), config).await;
    h.input("go");
    log.wait_for("first").await;
    h.send(Op::SetMode { mode: to });
    gate.notify_one();
    (h, log)
}

async fn check_plan(mut h: Harness) {
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let reason = DenyReason::PlanReadOnly.model();
    let results = vec![
        result("c1", ToolStatus::Ok, Some("first")),
        result("c2", ToolStatus::Rejected, Some(&reason)),
    ];
    assert_eq!(h.sent()[1], tool_msg("a1", results));
    h.finish().await;
}

#[tokio::test]
async fn plan_mode_applies_immediately() {
    use PermissionMode::{AutoEdit, FullAuto, Plan};
    for (from, first, second) in [
        (FullAuto, Risk::Execute, Risk::Execute),
        (FullAuto, Risk::Execute, Risk::Edit),
        (AutoEdit, Risk::ReadOnly, Risk::Edit),
    ] {
        for hooks in [false, true] {
            let (h, log) = change(from, Plan, first, second, hooks).await;
            check_plan(h).await;
            if hooks {
                assert_eq!(log.lines(), ["before_tool", "first"]);
            } else {
                assert_eq!(log.lines(), ["first"]);
            }
        }
    }
}

#[tokio::test]
async fn ask_mode_applies_immediately() {
    use PermissionMode::{Ask, FullAuto, Plan};
    for mode in [Ask, Plan] {
        let (mut h, log) = change(FullAuto, Ask, Risk::Execute, Risk::Execute, true).await;
        let events = h
            .until(|e| {
                matches!(
                    e,
                    Event::ApprovalRequested { .. } | Event::TurnCompleted { .. }
                )
            })
            .await;
        assert!(matches!(
            events.last(),
            Some(Event::ApprovalRequested { call_id: Some(id), .. }) if id == "c2"
        ));
        assert_eq!(log.lines(), ["before_tool", "first"]);
        h.send(Op::SetMode { mode });
        h.send(Op::Approval {
            request_id: Harness::request_id(&events),
            decision: Decision::Allow,
        });
        if mode == Plan {
            check_plan(h).await;
            assert_eq!(log.lines(), ["before_tool", "first"]);
        } else {
            h.turn().await;
            assert_eq!(
                log.lines(),
                ["before_tool", "first", "run_command", "after_tool"]
            );
            h.finish().await;
        }
    }
}
