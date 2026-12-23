//! `loop_next` / `loop_stop`: their exact definitions, and a self-paced loop paced by them
//! through the shared scheduler with an injected clock.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use naparnik_core::loops::{GoalCommand, LoopLimits, LoopPace, RunOutcome, Scheduler, StopReason};
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome, ToolRegistry};
use naparnik_tools::{GoalCheck, LoopNext, LoopStop, register_loop_tools};
use serde_json::json;

fn ctx() -> ToolContext {
    ToolContext::new(PathBuf::from("/p"), PathBuf::from("/p"))
}

#[test]
fn the_two_tools_have_exactly_these_definitions() {
    let pace = LoopPace::new();
    let next = LoopNext::new(pace.clone()).spec();
    assert_eq!(next.name, "loop_next");
    assert_eq!(
        next.description,
        "Self-paced /loop only: run the task again in delay_seconds (60-3600)."
    );
    assert_eq!(
        next.parameters,
        json!({
            "type": "object",
            "properties": {
                "delay_seconds": {"type": "integer"},
                "reason": {"type": "string"},
            },
            "required": ["delay_seconds", "reason"],
            "additionalProperties": false,
        })
    );
    let stop = LoopStop::new(pace.clone()).spec();
    assert_eq!(stop.name, "loop_stop");
    assert_eq!(stop.description, "Self-paced /loop only: end the loop.");
    assert_eq!(
        stop.parameters,
        json!({
            "type": "object",
            "properties": {
                "reason": {"type": "string"},
            },
            "required": ["reason"],
            "additionalProperties": false,
        })
    );
    // Read-only: never asked about.
    let args = json!({"delay_seconds": 60, "reason": "r"});
    assert_eq!(
        LoopNext::new(pace.clone()).risk(&args, &ctx()),
        Risk::ReadOnly
    );
    assert_eq!(LoopStop::new(pace).risk(&args, &ctx()), Risk::ReadOnly);
}

/// Offered to the model only while a self-paced loop exists; registered always.
#[test]
fn the_tools_are_offered_only_while_a_self_paced_loop_exists() {
    let pace = LoopPace::new();
    let mut registry = ToolRegistry::new();
    register_loop_tools(&mut registry, &pace).unwrap();
    assert_eq!(registry.names(), ["loop_next", "loop_stop", "goal_check"]);
    assert!(registry.client_tools().is_empty());
    let mut scheduler = Scheduler::new(LoopLimits::default(), pace.clone());
    let t0 = Instant::now();
    scheduler
        .create(Some(Duration::from_secs(300)), "a", t0)
        .unwrap();
    assert!(
        registry.client_tools().is_empty(),
        "a fixed loop needs no tools"
    );
    scheduler.create(None, "b", t0).unwrap();
    let offered: Vec<String> = registry
        .client_tools()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(offered, ["loop_next", "loop_stop"]);
    scheduler.clear();
    assert!(registry.client_tools().is_empty());
}

/// The model calls `loop_next` in run 1 (asking for 5 s: 60 s are used and it is told so) and
/// `loop_stop` in run 2; outside a run both answer with an error and change nothing.
#[tokio::test]
async fn loop_next_then_loop_stop_pace_and_end_the_loop() {
    let pace = LoopPace::new();
    let next = LoopNext::new(pace.clone());
    let stop = LoopStop::new(pace.clone());
    let mut scheduler = Scheduler::new(LoopLimits::default(), pace.clone());
    let t0 = Instant::now();

    let outside = next
        .run(json!({"delay_seconds": 120, "reason": "r"}), &ctx())
        .await;
    assert_eq!(outside.status, ToolOutcome::Error);
    assert!(
        outside.text.contains("no /loop run without an interval"),
        "{}",
        outside.text
    );

    scheduler.create(None, "проверь сборку", t0).unwrap();
    let (run, _) = scheduler.take_due(t0, None);
    assert_eq!(run.unwrap().run, 1);
    let out = next
        .run(
            json!({"delay_seconds": 5, "reason": "подождать сборку"}),
            &ctx(),
        )
        .await;
    assert_eq!(out.status, ToolOutcome::Ok);
    assert_eq!(
        out.text,
        "Next run in 60 s (5 s asked; 60 to 3600 allowed)."
    );
    let t1 = t0 + Duration::from_secs(30);
    assert!(scheduler.run_finished(RunOutcome::Completed, t1).is_empty());
    assert_eq!(scheduler.next_due(), Some(t1 + Duration::from_secs(60)));
    assert_eq!(
        scheduler.take_due(t1 + Duration::from_secs(59), None).0,
        None
    );

    let (run, _) = scheduler.take_due(t1 + Duration::from_secs(60), None);
    assert_eq!(run.unwrap().run, 2);
    let out = stop.run(json!({"reason": "сборка прошла"}), &ctx()).await;
    assert_eq!(
        (out.status, out.text.as_str()),
        (ToolOutcome::Ok, "The loop will stop after this turn.")
    );
    let ended = scheduler
        .run_finished(RunOutcome::Completed, t1 + Duration::from_secs(70))
        .remove(0);
    assert_eq!(ended.reason, StopReason::Model("сборка прошла".into()));
    assert!(scheduler.is_empty());
    assert!(!pace.offered());
    let late = stop.run(json!({"reason": "x"}), &ctx()).await;
    assert_eq!(late.status, ToolOutcome::Error);

    let bad = next.run(json!({"delay_seconds": "soon"}), &ctx()).await;
    assert_eq!(bad.status, ToolOutcome::Error);
}

/// `goal_check` is offered with a goal only and takes nothing but `true` or `false`.
#[tokio::test]
async fn goal_check_reports_the_goal() {
    let pace = LoopPace::new();
    let mut registry = ToolRegistry::new();
    register_loop_tools(&mut registry, &pace).unwrap();
    let tool = GoalCheck::new(pace.clone());
    let mut scheduler = Scheduler::new(LoopLimits::default(), pace);
    let now = Instant::now();
    let met = json!({"met": true, "reason": "готово"});
    let outside = tool.run(met.clone(), &ctx()).await;
    assert_eq!(outside.status, ToolOutcome::Error);

    scheduler.goal_command(GoalCommand::Set("x".into()), now);
    let offered = registry.client_tools();
    let names: Vec<&str> = offered.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["goal_check"]);
    assert_eq!(tool.risk(&met, &ctx()), Risk::ReadOnly);
    assert!(scheduler.take_due(now, None).0.is_some());
    for unclear in [json!({"met": "да", "reason": "r"}), json!({"reason": "r"})] {
        let out = tool.run(unclear, &ctx()).await;
        assert_eq!(out.status, ToolOutcome::Error);
    }
    assert!(
        scheduler
            .run_finished(RunOutcome::Completed, now)
            .is_empty()
    );
    assert!(scheduler.take_due(now, None).0.is_some());
    assert_eq!(tool.run(met, &ctx()).await.status, ToolOutcome::Ok);
    let ended = scheduler.run_finished(RunOutcome::Completed, now).remove(0);
    assert_eq!(ended.reason, StopReason::Met("готово".into()));
    assert!(registry.client_tools().is_empty());
}
