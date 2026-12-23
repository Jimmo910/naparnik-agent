//! A running tool asks the user and watches the permission policy (`engine/tool_host.rs`);
//! `Tool::parallel` calls run together.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::{Harness, Log, budget, config, policy, result, tool_msg};
use naparnik_api::ToolStatus;
use naparnik_core::config::{AgentConsent, PermissionMode};
use naparnik_core::engine::{EngineConfig, ToolQuestion};
use naparnik_core::protocol::{AgentQuestion, ApprovalKind, CallStatus, Decision, Event, Op, Risk};
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::{Value, json};
use tokio::sync::Notify;

const INTERRUPTED: &str = "Interrupted by the user";
const NON_INTERACTIVE: &str =
    "Run without a user interface: the action is not allowed by the permission mode";

/// A parallel tool that is not read-only. The `do` argument: `ask` asks and returns the answer,
/// `agent` asks for an agent in the sandbox, `give_up` asks until `gate` opens, `leave` returns while a task of its own still asks,
/// `detach` does the same but hangs, `watch` waits for a new mode.
struct Asker {
    log: Log,
    gate: Arc<Notify>,
}

fn arg(args: &Value, key: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn question(summary: &str) -> ToolQuestion {
    ToolQuestion {
        kind: ApprovalKind::Tool,
        summary: summary.to_owned(),
        risk: Some(Risk::Edit),
        reason: Some("why".into()),
        preview: Some("diff".into()),
        agent: None,
        reads_outside: Vec::new(),
        always: None,
        key: None,
        user: None,
    }
}

impl Asker {
    /// Asks from a task that outlives the call.
    fn ask_apart(&self, name: &str, ctx: &ToolContext) {
        let (log, name, ctx) = (self.log.clone(), name.to_owned(), ctx.clone());
        tokio::spawn(async move {
            let answer = ctx.ask_user(question(&name)).await;
            log.push(format!("{name}: {answer:?}"));
        });
    }
}

#[async_trait]
impl Tool for Asker {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "asker".into(),
            description: "asks".into(),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        Risk::Execute
    }

    fn summary(&self, args: &Value, _: &ToolContext) -> String {
        arg(args, "name")
    }

    async fn precheck(&self, args: &Value, _: &ToolContext) -> Option<ToolOutput> {
        match arg(args, "do").as_str() {
            "impossible" => Some(ToolOutput::error("cannot work").with_display("нельзя")),
            "stuck" => std::future::pending().await,
            _ => None,
        }
    }

    fn parallel(&self) -> bool {
        true
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let name = arg(&args, "name");
        self.log.push(format!("start {name}"));
        match arg(&args, "do").as_str() {
            "give_up" => tokio::select! {
                answer = ctx.ask_user(question(&name)) => ToolOutput::ok(format!("{answer:?}")),
                () = self.gate.notified() => ToolOutput::ok("gave up"),
            },
            "leave" => {
                self.ask_apart(&name, ctx);
                self.gate.notified().await;
                ToolOutput::ok("left")
            }
            "detach" => {
                self.ask_apart(&name, ctx);
                std::future::pending().await
            }
            "watch" => {
                let host = ctx.host.as_ref().unwrap();
                let mut changes = host.policy_changes();
                self.log.push(format!("mode {}", host.policy().mode()));
                changes.changed().await.unwrap();
                ToolOutput::ok(host.policy().mode().to_string())
            }
            action => {
                let mut question = question(&name);
                if action == "agent" {
                    question.agent = Some(AgentQuestion::Call { sandboxed: true });
                }
                ToolOutput::ok(format!("{:?}", ctx.ask_user(question).await))
            }
        }
    }
}

/// An engine in full-auto whose model calls `asker` once per `(id, do)`; the id is the name.
struct Run {
    h: Harness,
    log: Log,
    gate: Arc<Notify>,
}

async fn start(calls: &[(&str, &str)], config: EngineConfig, interrupted: bool) -> Run {
    let args: Vec<String> = calls
        .iter()
        .map(|(id, action)| json!({"name": id, "do": action}).to_string())
        .collect();
    let calls: Vec<(&str, &str, &str)> = calls
        .iter()
        .zip(&args)
        .map(|((id, _), args)| (*id, "asker", args.as_str()))
        .collect();
    let script = ScriptedBackend::new();
    let after = if interrupted {
        SseBuilder::new().tool_message("t1", "a1", calls[0].0, "asker", "rejected", None)
    } else {
        SseBuilder::new()
            .assistant_start("a2", "t1")
            .assistant_final("a2", "t1", "Готово.", &[], "stop", None)
    };
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
        )
        .expect_send(after)
        .always_budget(Ok(budget()));
    let (log, gate) = (Log::default(), Arc::new(Notify::new()));
    let mut tools = ToolRegistry::new();
    tools
        .register(Arc::new(Asker {
            log: log.clone(),
            gate: Arc::clone(&gate),
        }))
        .unwrap();
    let h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config).await;
    h.input("go");
    Run { h, log, gate }
}

impl Run {
    /// The next question must be `request_id` of the call `id`.
    async fn asked(&mut self, request_id: u64, id: &str) {
        let events = self
            .h
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        assert_eq!(
            events.last(),
            Some(&Event::ApprovalRequested {
                request_id,
                call_id: Some(id.into()),
                kind: ApprovalKind::Tool,
                summary: id.into(),
                risk: Some(Risk::Edit),
                reason: Some("why".into()),
                preview: Some("diff".into()),
                agent: None,
                reads_outside: Vec::new(),
                always: None,
            })
        );
    }

    fn answer(&self, request_id: u64, decision: Decision) {
        self.h.send(Op::Approval {
            request_id,
            decision,
        });
    }

    async fn finished(&mut self, id: &str) {
        self.h
            .until(|e| matches!(e, Event::ToolCallFinished { call_id, .. } if call_id == id))
            .await;
    }

    /// The rest of the turn asks nothing; the model got `results`.
    async fn ends_with(mut self, results: &[(&str, &str)]) {
        let events = self.h.turn().await;
        assert!(
            matches!(events.last(), Some(Event::TurnCompleted { .. })),
            "{events:?}"
        );
        assert_eq!(questions(&events), 0, "{events:?}");
        let results = results
            .iter()
            .map(|(id, text)| result(id, ToolStatus::Ok, Some(text)))
            .collect();
        assert_eq!(self.h.sent()[1], tool_msg("a1", results));
        self.h.finish().await;
    }
}

fn questions(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| matches!(e, Event::ApprovalRequested { .. }))
        .count()
}

fn deny(comment: &str) -> Decision {
    Decision::Deny {
        comment: Some(comment.into()),
    }
}

#[tokio::test]
async fn a_call_that_cannot_work_is_not_run() {
    let mut run = start(&[("c1", "impossible")], config(), false).await;
    let events = run.h.turn().await;
    let failed = Event::ToolCallFinished {
        call_id: "c1".into(),
        status: CallStatus::Error,
        output_preview: "нельзя".into(),
        missing: false,
    };
    assert!(events.contains(&failed), "{events:?}");
    let results = vec![result("c1", ToolStatus::Error, Some("cannot work"))];
    assert_eq!(run.h.sent()[1], tool_msg("a1", results));
    assert!(run.log.lines().is_empty());
    run.h.finish().await;
}

#[tokio::test]
async fn an_interrupt_ends_a_slow_precheck() {
    let mut run = start(&[("c1", "stuck")], config(), true).await;
    run.h
        .until(|e| matches!(e, Event::ToolCallStarted { .. }))
        .await;
    run.h.send(Op::Interrupt);
    let events = run.h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    run.h.finish().await;
}

/// `/agents ask` during a turn: the consent is gone from the policy the running tools see, a new
/// question is shown again, and what is saved is withdrawn; idle it works too.
#[tokio::test]
async fn agents_ask_again_at_once_and_after_the_turn() {
    for failure in [None, Some("диск только для чтения")] {
        let saved = Log::default();
        let calls = saved.clone();
        let mut config = config();
        config.persist_agents = Some(Arc::new(move |consent| {
            calls.push(format!("{consent:?}"));
            match failure {
                Some(why) if consent.is_none() => Err(why.to_owned()),
                _ => Ok(()),
            }
        }));
        let told = |e: &Event| match (e, failure) {
            (Event::Notice { message }, None) => message.contains("снова спрашивают"),
            (Event::Warning { message }, Some(why)) => {
                message.contains(why) && message.contains("только до конца сеанса")
            }
            _ => false,
        };
        let mut run = start(&[("c1", "agent"), ("c2", "ask")], config, false).await;
        let agent = |e: &Event| matches!(e, Event::ApprovalRequested { call_id: Some(id), .. } if id == "c1");
        run.h.until(agent).await;
        run.answer(1, Decision::AllowAlways);
        run.h
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        let policy = run.h.engine.policy.clone();
        assert_eq!(policy.borrow().agents(), Some(AgentConsent::InSandbox));
        run.h.send(Op::AgentsAsk);
        run.h.until(told).await;
        assert_eq!(policy.borrow().agents(), None);
        run.answer(2, Decision::Allow);
        run.h.turn().await;
        run.h.send(Op::AgentsAsk);
        run.h.until(told).await;
        assert_eq!(saved.lines(), ["Some(InSandbox)", "None", "None"]);
        run.h.finish().await;
    }
}

#[tokio::test]
async fn parallel_tools_ask_one_after_another_and_each_gets_its_own_answer() {
    let mut run = start(&[("c1", "ask"), ("c2", "ask")], config(), false).await;
    run.asked(1, "c1").await;
    // Both run although neither is read-only and no answer was given.
    run.log.wait_for("start c2").await;
    run.answer(1, deny("не надо"));
    run.asked(2, "c2").await;
    run.answer(2, Decision::Allow);
    run.ends_with(&[("c1", &format!("{:?}", deny("не надо"))), ("c2", "Allow")])
        .await;
}

/// "Always" about agents answers the waiting question of another agent at once, also behind one
/// that stays open; that it could not be saved is said.
#[tokio::test]
async fn always_about_agents_answers_the_waiting_questions() {
    let mut config = config();
    config.persist_agents = Some(Arc::new(|consent| {
        assert_eq!(consent, Some(AgentConsent::InSandbox));
        Err("диск только для чтения".to_owned())
    }));
    let calls = [("c1", "agent"), ("c2", "ask"), ("c3", "agent")];
    let mut run = start(&calls, config, false).await;
    run.h
        .until(|e| matches!(e, Event::ApprovalRequested { request_id: 1, .. }))
        .await;
    run.log.wait_for("start c3").await;
    run.answer(1, Decision::AllowAlways);
    let events = run
        .h
        .until(|e| matches!(e, Event::ToolCallFinished { call_id, .. } if call_id == "c3"))
        .await;
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Warning { message } if message.contains("диск только для чтения")
    )));
    // The next request is the only other question.
    run.answer(2, deny("нет"));
    let denied = format!("{:?}", deny("нет"));
    let events = run.h.turn().await;
    let shown =
        |e: &Event| matches!(e, Event::ApprovalRequested { call_id: Some(id), .. } if id != "c2");
    assert!(!events.iter().any(shown), "{events:?}");
    let results = [("c1", "Allow"), ("c2", denied.as_str()), ("c3", "Allow")]
        .map(|(id, text)| result(id, ToolStatus::Ok, Some(text)));
    assert_eq!(run.h.sent()[1], tool_msg("a1", results.into()));
    run.h.finish().await;
}

#[tokio::test]
async fn stale_and_repeated_answers_do_nothing() {
    let mut run = start(&[("c1", "ask"), ("c2", "ask")], config(), false).await;
    run.asked(1, "c1").await;
    run.answer(7, deny("stale"));
    // Not shown yet: an answer cannot come before its question.
    run.answer(2, deny("early"));
    run.answer(1, Decision::Allow);
    run.answer(1, deny("repeated"));
    run.asked(2, "c2").await;
    run.answer(1, deny("repeated"));
    run.answer(2, Decision::AllowAlways);
    run.ends_with(&[("c1", "Allow"), ("c2", "AllowAlways")])
        .await;
}

#[tokio::test]
async fn a_queued_question_of_an_ended_tool_is_never_shown() {
    for action in ["give_up", "leave"] {
        let calls = [("c1", "ask"), ("c2", action), ("c3", "ask")];
        let mut run = start(&calls, config(), false).await;
        run.asked(1, "c1").await;
        run.log.wait_for("start c2").await;
        run.gate.notify_one();
        run.finished("c2").await;
        run.answer(1, Decision::Allow);
        run.asked(2, "c3").await;
        run.answer(2, Decision::Allow);
        let ended = if action == "leave" { "left" } else { "gave up" };
        run.ends_with(&[("c1", "Allow"), ("c2", ended), ("c3", "Allow")])
            .await;
    }
}

#[tokio::test]
async fn a_shown_question_of_an_ended_tool_frees_the_screen() {
    let mut run = start(&[("c1", "give_up"), ("c2", "ask")], config(), false).await;
    run.asked(1, "c1").await;
    run.gate.notify_one();
    run.asked(2, "c2").await;
    run.answer(1, deny("stale"));
    run.answer(2, Decision::Allow);
    run.ends_with(&[("c1", "gave up"), ("c2", "Allow")]).await;

    // The same when the call ends but a task of its own still waits.
    let mut run = start(&[("c1", "leave"), ("c2", "watch")], config(), false).await;
    run.asked(1, "c1").await;
    run.gate.notify_one();
    run.finished("c1").await;
    run.log
        .wait_for(&format!("c1: {:?}", deny(INTERRUPTED)))
        .await;
    run.h.send(Op::SetMode {
        mode: PermissionMode::Ask,
    });
    run.ends_with(&[("c1", "left"), ("c2", "ask")]).await;
}

#[tokio::test]
async fn interrupt_and_shutdown_refuse_the_shown_and_the_queued_question() {
    for op in [Op::Interrupt, Op::Shutdown] {
        let mut run = start(&[("c1", "detach"), ("c2", "detach")], config(), true).await;
        let events = run
            .h
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        assert_eq!(questions(&events), 1);
        run.log.wait_for("start c2").await;
        run.h.send(op.clone());
        let events = run.h.turn().await;
        assert_eq!(events.last(), Some(&Event::TurnInterrupted));
        assert_eq!(questions(&events), 0, "{events:?}");
        for id in ["c1", "c2"] {
            run.log
                .wait_for(&format!("{id}: {:?}", deny(INTERRUPTED)))
                .await;
        }
        if op == Op::Interrupt {
            run.h.finish().await;
        }
    }
}

#[tokio::test]
async fn a_running_tool_sees_a_new_mode() {
    let run = start(&[("c1", "watch")], config(), false).await;
    run.log.wait_for("mode full-auto").await;
    run.h.send(Op::SetMode {
        mode: PermissionMode::Plan,
    });
    run.ends_with(&[("c1", "plan")]).await;
}

#[tokio::test]
async fn a_non_interactive_run_refuses_at_once_without_an_event() {
    let mut config = config();
    config.non_interactive = true;
    let run = start(&[("c1", "ask")], config, false).await;
    run.ends_with(&[("c1", &format!("{:?}", deny(NON_INTERACTIVE)))])
        .await;
}

#[tokio::test]
async fn without_an_engine_the_answer_is_a_refusal() {
    let ctx = ToolContext::new("/proj".into(), "/proj".into());
    assert_eq!(ctx.ask_user(question("x")).await, deny(NON_INTERACTIVE));
}
