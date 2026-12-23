#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Checks after edits through the engine: no check runs in `plan` mode (the policy denies the
//! edit, so there is nothing to check); the same call in `full-auto` runs the check and the
//! model gets its output in the tool result.
#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use naparnik_api::{Budget, BudgetLimits, OutgoingContent, ToolStatus};
use naparnik_core::config::{Check, CheckOrigin, PermissionMode, PermissionRules};
use naparnik_core::engine::{Engine, EngineConfig};
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use naparnik_tools::Checks;
use serde_json::json;

const WAIT: Duration = Duration::from_secs(20);

/// One turn: the model writes `a.bsl`, then finishes. Returns the tool result the model got.
#[allow(clippy::panic)] // test helper: panicking fails the test
async fn write_turn(root: &Path, mode: PermissionMode) -> (ToolStatus, String) {
    let check = Check {
        glob: "**/*.bsl".into(),
        command: ["sh", "-c", "touch \"$1.ran\"; echo checked", "sh", "{path}"]
            .map(str::to_owned)
            .to_vec(),
        timeout_sec: 30,
        max_output: 4000,
        origin: CheckOrigin::User,
    };
    let mut tools = ToolRegistry::new();
    let checks = Arc::new(Checks::new(&[check], true).unwrap());
    let outputs = Default::default();
    naparnik_tools::register_all_with_checks(&mut tools, Some(checks), &outputs).unwrap();

    let args = json!({"path": "a.bsl", "content": "x"}).to_string();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final(
                    "a1",
                    "u1",
                    "",
                    &[("w1", "write_file", &args)],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(
            SseBuilder::new()
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Готово.", &[], "stop", None),
        )
        .always_budget(Ok(Budget {
            limits: BudgetLimits::default(),
        }));
    let policy =
        PermissionPolicy::new(mode, &PermissionRules::default(), root, Vec::new()).unwrap();
    let mut config = EngineConfig::new(root.to_path_buf(), root.to_path_buf());
    config.session_id = "s1".to_owned();
    let mut engine = Engine::spawn(script.shared(), tools, policy, config);

    engine
        .ops
        .send(Op::UserInput {
            text: "go".to_owned(),
        })
        .unwrap();
    loop {
        let event = tokio::time::timeout(WAIT, engine.events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::TurnCompleted { .. } => break,
            Event::Error { message, .. } => panic!("{message}"),
            Event::ApprovalRequested { .. } => panic!("no question expected in {mode}"),
            _ => {}
        }
    }
    engine.ops.send(Op::Shutdown).unwrap();
    tokio::time::timeout(WAIT, &mut engine.task)
        .await
        .unwrap()
        .unwrap();

    let sent = script.sent();
    let OutgoingContent::ToolResults(results) = &sent[1].1.content else {
        panic!("not tool results: {:?}", sent[1].1);
    };
    assert_eq!(results.len(), 1);
    (
        results[0].status,
        results[0].content.clone().unwrap_or_default(),
    )
}

#[tokio::test]
async fn no_check_runs_in_plan_mode() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let (status, content) = write_turn(&root, PermissionMode::Plan).await;
    assert_eq!(status, ToolStatus::Rejected, "{content}");
    assert!(!root.join("a.bsl").exists());
    assert!(!root.join("a.bsl.ran").exists());
    assert!(!content.contains("check after the edit"), "{content}");
}

#[tokio::test]
async fn the_check_runs_through_the_engine_when_edits_are_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let (status, content) = write_turn(&root, PermissionMode::FullAuto).await;
    assert_eq!(status, ToolStatus::Ok, "{content}");
    assert!(root.join("a.bsl.ran").exists());
    assert!(content.contains("check after the edit"), "{content}");
    assert!(content.ends_with("exit code: 0\nchecked\n"), "{content}");
}
