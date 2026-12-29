//! A call that asks to run without the command sandbox (`unsandboxed: true` + `reason`): always
//! asked (every mode, `allow` rules do not cover it, no "allow always" effect), refused in
//! `exec`, refused by the policy where the policy refuses. With confirmations off (`--yolo`) it
//! runs at once, also in `exec`, unless an `ask` rule covers it; ordinary calls stay sandboxed.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};

use common::{FakeTool, Harness, Log, budget, config, policy, policy_with, registry};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::permissions::Confirmations;
use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op, Risk};
use naparnik_testkit::{ScriptedBackend, SseBuilder};

const ESCALATION: &str = r#"{"command":"npm ci","unsandboxed":true,"reason":"нужна сеть"}"#;
const REASON: &str = "команда будет выполнена БЕЗ изоляции (песочницы); причина: нужна сеть";
const NOT_CONFIRMED: &str =
    "запуск без интерфейса: команду без песочницы некому подтвердить, она не выполнена";

fn call_turn(user: &str, assistant: &str, call: &str, args: &str) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(assistant, user)
        .assistant_final(
            assistant,
            user,
            "",
            &[(call, "run_command", args)],
            "tool_calls",
            None,
        )
}

fn after(tool: &str, parent: &str, call: &str, last: &str) -> SseBuilder {
    SseBuilder::new()
        .tool_message(tool, parent, call, "run_command", "ok", None)
        .assistant_start(last, tool)
        .assistant_final(last, tool, "Готово.", &[], "stop", None)
}

fn commands(log: &Log) -> naparnik_core::tool::ToolRegistry {
    registry(vec![FakeTool::new("run_command", Risk::Execute, log)])
}

fn allow_all() -> PermissionRules {
    PermissionRules {
        allow: vec!["run_command".into()],
        ..PermissionRules::default()
    }
}

fn is_approval(e: &Event) -> bool {
    matches!(e, Event::ApprovalRequested { .. })
}

/// full-auto with an `allow` rule for every command: an ordinary call runs without a question,
/// the escalation is asked with its reason; "allow always" runs it once and saves nothing, so the
/// next escalation is asked again.
#[tokio::test]
async fn an_escalation_is_asked_in_full_auto_despite_allow_rules() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call_turn("u1", "a1", "c0", r#"{"command":"ls"}"#))
        .expect_send(after("t0", "a1", "c0", "a2"))
        .expect_send(call_turn("u2", "a3", "c1", ESCALATION))
        .expect_send(after("t1", "a3", "c1", "a4"))
        .expect_send(call_turn("u3", "a5", "c2", ESCALATION))
        .expect_send(after("t2", "a5", "c2", "a6"))
        .always_budget(Ok(budget()));
    let saved = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut config = config();
    let sink = Arc::clone(&saved);
    config.persist_rule = Some(Arc::new(move |rule| {
        sink.lock().unwrap().push(rule.to_owned());
        Ok(String::new())
    }));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        commands(&log),
        policy_with(PermissionMode::FullAuto, allow_all()),
        config,
    )
    .await;

    h.input("покажи");
    let events = h.turn().await;
    assert!(!events.iter().any(is_approval));

    for (n, call) in [(1u64, "c1"), (2, "c2")] {
        h.input("поставь зависимости");
        let events = h.until(is_approval).await;
        assert_eq!(
            events.last(),
            Some(&Event::ApprovalRequested {
                request_id: n,
                call_id: Some(call.into()),
                kind: ApprovalKind::Unsandboxed,
                summary: "npm ci".into(),
                risk: Some(Risk::Execute),
                reason: Some(REASON.into()),
                preview: None,
                agent: None,
                reads_outside: Vec::new(),
                always: None,
            })
        );
        h.send(Op::Approval {
            request_id: Harness::request_id(&events),
            decision: Decision::AllowAlways,
        });
        h.turn().await;
    }
    assert_eq!(
        log.lines(),
        [
            "start run_command ls",
            "end run_command ls",
            "start run_command npm ci unsandboxed",
            "end run_command npm ci",
            "start run_command npm ci unsandboxed",
            "end run_command npm ci",
        ]
    );
    assert!(saved.lock().unwrap().is_empty());
    h.finish().await;
}

#[tokio::test]
async fn an_escalation_shows_the_tool_notice_and_the_reason_together() {
    let script = ScriptedBackend::new();
    let args = r#"{"command":"npm ci","unsandboxed":true,"reason":"нужна сеть","must_ask":"Проверьте настройки вложений."}"#;
    script
        .expect_create("conv-1")
        .expect_send(call_turn("u1", "a1", "c1", args))
        .expect_send(after("t1", "a1", "c1", "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        commands(&log),
        policy_with(PermissionMode::FullAuto, allow_all())
            .with_confirmations(Confirmations::SkipAll),
        config(),
    )
    .await;
    h.input("поставь");
    let events = h.until(is_approval).await;
    assert!(matches!(
        events.last(),
        Some(Event::ApprovalRequested {
            kind: ApprovalKind::Unsandboxed, reason: Some(reason), always: None, ..
        }) if reason.starts_with("Проверьте настройки вложений.") && reason.contains(REASON)
    ));
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    h.turn().await;
    assert!(log.lines().is_empty());
    h.finish().await;
}

#[tokio::test]
async fn a_denied_escalation_does_not_run() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call_turn("u1", "a1", "c1", ESCALATION))
        .expect_send(after("t1", "a1", "c1", "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        commands(&log),
        policy(PermissionMode::FullAuto),
        config(),
    )
    .await;
    h.input("поставь");
    let events = h.until(is_approval).await;
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    h.turn().await;
    assert!(log.lines().is_empty());
    h.finish().await;
}

/// `exec`: refused without a question, even in full-auto with an allow rule.
#[tokio::test]
async fn an_escalation_is_refused_in_exec() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call_turn("u1", "a1", "c1", ESCALATION))
        .expect_send(after("t1", "a1", "c1", "a2"))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.non_interactive = true;
    let log = Log::default();
    let mut h = Harness::start(
        script,
        commands(&log),
        policy_with(PermissionMode::FullAuto, allow_all()),
        config,
    )
    .await;
    h.input("поставь");
    let events = h.turn().await;
    assert!(!events.iter().any(is_approval));
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ToolCallFinished { call_id, output_preview, .. }
                if call_id == "c1" && output_preview == NOT_CONFIRMED
        )),
        "{events:?}"
    );
    assert!(log.lines().is_empty());
    h.finish().await;
}

/// The policy's refusal stands (plan mode, deny rules): no question.
#[tokio::test]
async fn a_policy_refusal_is_not_turned_into_a_question() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call_turn("u1", "a1", "c1", ESCALATION))
        .expect_send(after("t1", "a1", "c1", "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        commands(&log),
        policy(PermissionMode::Plan),
        config(),
    )
    .await;
    h.input("поставь");
    let events = h.turn().await;
    assert!(!events.iter().any(is_approval));
    assert!(log.lines().is_empty());
    h.finish().await;
}

/// `--yolo` (full-auto, confirmations off): the escalation runs without the sandbox and without a
/// question, in the dialogue and in `exec`; an ordinary call before it still runs sandboxed.
#[tokio::test]
async fn an_escalation_runs_at_once_under_yolo_also_in_exec() {
    for non_interactive in [false, true] {
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(call_turn("u1", "a1", "c0", r#"{"command":"ls"}"#))
            .expect_send(after("t0", "a1", "c0", "a2"))
            .expect_send(call_turn("u2", "a3", "c1", ESCALATION))
            .expect_send(after("t1", "a3", "c1", "a4"))
            .always_budget(Ok(budget()));
        let mut config = config();
        config.non_interactive = non_interactive;
        let log = Log::default();
        let mut h = Harness::start(
            script,
            commands(&log),
            policy(PermissionMode::FullAuto).with_confirmations(Confirmations::SkipAll),
            config,
        )
        .await;
        h.input("покажи");
        let events = h.turn().await;
        assert!(!events.iter().any(is_approval), "{events:?}");
        h.input("поставь зависимости");
        let events = h.turn().await;
        assert!(!events.iter().any(is_approval), "{events:?}");
        assert_eq!(
            log.lines(),
            [
                "start run_command ls",
                "end run_command ls",
                "start run_command npm ci unsandboxed",
                "end run_command npm ci",
            ],
            "non_interactive = {non_interactive}"
        );
        h.finish().await;
    }
}

/// Confirmations off do not skip an `ask` rule: the escalation it covers is still asked (as an
/// escalation, with the reason), and refused in `exec`.
#[tokio::test]
async fn an_ask_rule_still_asks_an_escalation_under_yolo() {
    let rules = PermissionRules {
        ask: vec!["run_command(npm *)".into()],
        ..PermissionRules::default()
    };
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call_turn("u1", "a1", "c1", ESCALATION))
        .expect_send(after("t1", "a1", "c1", "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        commands(&log),
        policy_with(PermissionMode::FullAuto, rules).with_confirmations(Confirmations::SkipAll),
        config(),
    )
    .await;
    h.input("поставь");
    let events = h.until(is_approval).await;
    assert!(
        matches!(
            events.last(),
            Some(Event::ApprovalRequested { kind: ApprovalKind::Unsandboxed, reason: Some(r), .. })
                if r.starts_with("нужно подтверждение по правилу run_command(npm *)")
                    && r.ends_with(REASON)
        ),
        "{events:?}"
    );
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    h.turn().await;
    assert!(log.lines().is_empty());
    h.finish().await;
}
