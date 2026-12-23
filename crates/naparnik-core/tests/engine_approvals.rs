//! Approvals: allow, deny with a comment, allow always (persisted), policy refusals,
//! non-interactive runs and the server-tool auto-accept limit.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};

use common::{
    FakeTool, Harness, Log, budget, config, policy, policy_with, registry, result, tool_msg,
};
use naparnik_api::ToolStatus;
use naparnik_core::config::{PermissionMode, PermissionRules, ServerToolsSettings};
use naparnik_core::permissions::Confirmations;
use naparnik_core::protocol::{ApprovalKind, CallStatus, Decision, Event, Op, Risk, ToolKind};
use naparnik_testkit::{ScriptedBackend, SseBuilder};

/// The model gets the English refusal, the screen the Russian one.
const NON_INTERACTIVE: &str =
    "Run without a user interface: the action is not allowed by the permission mode";
const NON_INTERACTIVE_SCREEN: &str = "запуск без интерфейса: действие не разрешено режимом";

fn calls_stream(user: &str, assistant: &str, calls: &[(&str, &str, &str)]) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "", calls, "tool_calls", None)
}

/// The stream after the tool results: one echo `t1` and a final answer `a2`.
fn after_results(call: &str, status: &str) -> SseBuilder {
    SseBuilder::new()
        .tool_message("t1", "a1", call, "edit_file", status, None)
        .assistant_start("a2", "t1")
        .assistant_final("a2", "t1", "Готово.", &[], "stop", None)
}

fn edit_tools(log: &Log) -> naparnik_core::tool::ToolRegistry {
    registry(vec![FakeTool::new("edit_file", Risk::Edit, log)])
}

fn approve(h: &Harness, events: &[Event], decision: Decision) {
    h.send(Op::Approval {
        request_id: Harness::request_id(events),
        decision,
    });
}

fn is_approval(e: &Event) -> bool {
    matches!(e, Event::ApprovalRequested { .. })
}

#[tokio::test]
async fn approval_allow_runs_the_call() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(after_results("c1", "ok"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("поправь");
    let events = h.until(is_approval).await;
    assert_eq!(
        events.last(),
        Some(&Event::ApprovalRequested {
            request_id: 1,
            call_id: Some("c1".into()),
            kind: ApprovalKind::Tool,
            summary: "a.txt".into(),
            risk: Some(Risk::Edit),
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: Some("edit_file".into()),
        })
    );
    assert!(log.lines().is_empty(), "nothing runs before the answer");
    approve(&h, &events, Decision::Allow);
    let events = h.turn().await;

    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result("c1", ToolStatus::Ok, Some("edit_file done a.txt"))]
        )
    );
    assert_eq!(
        log.lines(),
        ["start edit_file a.txt", "end edit_file a.txt"]
    );
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            last_message_uuid: Some("a2".into()),
            denied_calls: 0,
            executed_calls: 1,
            stopped_by_user: false,
        })
    );
    h.finish().await;
}

/// The question for a client call carries the tool's preview of it (the diff of an edit).
#[tokio::test]
async fn an_edit_approval_carries_the_tools_preview() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(after_results("c1", "ok"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let diff = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-x\n+y";
    let tools = registry(vec![
        FakeTool::new("edit_file", Risk::Edit, &log).with_preview(diff),
    ]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::Ask), config()).await;

    h.input("поправь");
    let events = h.until(is_approval).await;
    assert_eq!(
        events.last(),
        Some(&Event::ApprovalRequested {
            request_id: 1,
            call_id: Some("c1".into()),
            kind: ApprovalKind::Tool,
            summary: "a.txt".into(),
            risk: Some(Risk::Edit),
            reason: None,
            preview: Some(diff.into()),
            agent: None,
            reads_outside: Vec::new(),
            always: Some("edit_file".into()),
        })
    );
    assert!(log.lines().is_empty(), "the preview does not run the call");
    approve(&h, &events, Decision::Allow);
    h.turn().await;
    assert_eq!(
        log.lines(),
        ["start edit_file a.txt", "end edit_file a.txt"]
    );
    h.finish().await;
}

#[tokio::test]
async fn approval_deny_sends_the_comment_to_the_model() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(after_results("c1", "rejected"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("поправь");
    let events = h.until(is_approval).await;
    approve(
        &h,
        &events,
        Decision::Deny {
            comment: Some("не трогай этот файл".into()),
        },
    );
    let events = h.turn().await;

    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result(
                "c1",
                ToolStatus::Rejected,
                Some("не трогай этот файл")
            )]
        )
    );
    assert!(log.lines().is_empty());
    assert!(events.contains(&Event::ToolCallFinished {
        call_id: "c1".into(),
        status: CallStatus::Rejected,
        output_preview: "не трогай этот файл".into(),
        missing: false,
    }));
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            denied_calls: 1,
            executed_calls: 0,
            ..
        })
    ));
    h.finish().await;
}

#[tokio::test]
async fn approval_allow_always_persists_the_rule_and_the_next_call_is_not_asked() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", "edit_file", "ok", None)
                .assistant_start("a2", "t1")
                .assistant_final(
                    "a2",
                    "t1",
                    "",
                    &[("c2", "edit_file", r#"{"path":"b.txt"}"#)],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(
            SseBuilder::new()
                .tool_message("t2", "a2", "c2", "edit_file", "ok", None)
                .assistant_start("a3", "t2")
                .assistant_final("a3", "t2", "Готово.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let saved: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut config = config();
    let sink = Arc::clone(&saved);
    config.persist_rule = Some(Arc::new(move |rule| {
        sink.lock().unwrap().push(rule.to_owned());
        Ok(format!("сохранено: {rule}"))
    }));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy(PermissionMode::Ask),
        config,
    )
    .await;

    h.input("поправь оба");
    let events = h.until(is_approval).await;
    approve(&h, &events, Decision::AllowAlways);
    let events = h.turn().await;

    assert_eq!(*saved.lock().unwrap(), ["edit_file"]);
    // The note of the saved rule is an event for the front end, not a print.
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::Notice { message } if message == "сохранено: edit_file"
        )),
        "{events:?}"
    );
    assert!(
        !events.iter().any(is_approval),
        "the second edit is not asked: {events:?}"
    );
    assert_eq!(
        log.lines(),
        [
            "start edit_file a.txt",
            "end edit_file a.txt",
            "start edit_file b.txt",
            "end edit_file b.txt"
        ]
    );
    assert_eq!(
        h.sent()[2],
        tool_msg(
            "a2",
            vec![result("c2", ToolStatus::Ok, Some("edit_file done b.txt"))]
        )
    );
    h.finish().await;
}

#[tokio::test]
async fn allow_always_save_failure_is_a_warning_and_the_call_runs() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(after_results("c1", "ok"))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.persist_rule = Some(Arc::new(|_| Err("диск только для чтения".to_owned())));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy(PermissionMode::Ask),
        config,
    )
    .await;

    h.input("поправь");
    let events = h.until(is_approval).await;
    approve(&h, &events, Decision::AllowAlways);
    let events = h.turn().await;
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Warning { message } if message.contains("диск только для чтения")
    )));
    assert_eq!(log.lines().len(), 2);
    h.finish().await;
}

#[tokio::test]
async fn policy_deny_rejects_with_the_reason_without_asking() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(after_results("c1", "rejected"))
        .always_budget(Ok(budget()));
    let rules = PermissionRules {
        deny: vec!["edit_file".into()],
        ..PermissionRules::default()
    };
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy_with(PermissionMode::FullAuto, rules),
        config(),
    )
    .await;

    h.input("поправь");
    let events = h.turn().await;
    assert!(!events.iter().any(is_approval));
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result(
                "c1",
                ToolStatus::Rejected,
                Some("denied by the rule edit_file")
            )]
        )
    );
    // The screen shows the same refusal in Russian.
    assert!(events.iter().any(|e| matches!(e,
        Event::ToolCallFinished { call_id, output_preview, .. }
            if call_id == "c1" && output_preview == "запрещено правилом edit_file")));
    assert!(log.lines().is_empty());
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            denied_calls: 1,
            ..
        })
    ));
    h.finish().await;
}

#[tokio::test]
async fn plan_mode_refusal_is_english_for_the_model_and_russian_on_the_screen() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(after_results("c1", "rejected"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy(PermissionMode::Plan),
        config(),
    )
    .await;

    h.input("поправь");
    let events = h.turn().await;
    assert!(!events.iter().any(is_approval));
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result(
                "c1",
                ToolStatus::Rejected,
                Some("plan mode allows only reading")
            )]
        )
    );
    // The screen shows the same refusal in Russian.
    assert!(events.iter().any(|e| matches!(e,
        Event::ToolCallFinished { call_id, output_preview, .. }
            if call_id == "c1" && output_preview == "в режиме plan разрешено только чтение")));
    assert!(log.lines().is_empty());
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            denied_calls: 1,
            ..
        })
    ));
    h.finish().await;
}

#[tokio::test]
async fn non_interactive_ask_is_rejected_without_a_request() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(after_results("c1", "rejected"))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.non_interactive = true;
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy(PermissionMode::Ask),
        config,
    )
    .await;

    h.input("поправь");
    let events = h.turn().await;
    assert!(!events.iter().any(is_approval));
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![result("c1", ToolStatus::Rejected, Some(NON_INTERACTIVE))]
        )
    );
    assert!(events.contains(&Event::ToolCallFinished {
        call_id: "c1".into(),
        status: CallStatus::Rejected,
        output_preview: NON_INTERACTIVE_SCREEN.into(),
        missing: false,
    }));
    assert!(log.lines().is_empty());
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            denied_calls: 1,
            executed_calls: 0,
            ..
        })
    ));
    h.finish().await;
}

/// Neither `--yolo` nor an `allow` rule covers a call the tool wants asked about, "always" is not
/// offered, and without a user interface it is refused.
#[tokio::test]
async fn a_tool_can_insist_on_a_question() {
    let call = r#"{"path":"a.txt","must_ask":"чужой"}"#;
    for non_interactive in [false, true] {
        let status = if non_interactive { "rejected" } else { "ok" };
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(calls_stream("u1", "a1", &[("c1", "edit_file", call)]))
            .expect_send(after_results("c1", status))
            .always_budget(Ok(budget()));
        let mut config = config();
        config.non_interactive = non_interactive;
        let rules = PermissionRules {
            allow: vec!["edit_file".into()],
            ..PermissionRules::default()
        };
        let policy =
            policy_with(PermissionMode::FullAuto, rules).with_confirmations(Confirmations::SkipAll);
        let log = Log::default();
        let mut h = Harness::start(script, edit_tools(&log), policy, config).await;

        h.input("поправь");
        if non_interactive {
            let events = h.turn().await;
            assert!(!events.iter().any(is_approval));
            assert!(log.lines().is_empty());
        } else {
            let events = h.until(is_approval).await;
            let asked = |e: &Event| {
                matches!(e, Event::ApprovalRequested { reason: Some(reason), always: None, .. }
                    if reason == "чужой")
            };
            assert!(events.last().is_some_and(asked), "{events:?}");
            approve(&h, &events, Decision::Allow);
            h.turn().await;
            assert_eq!(log.lines().len(), 2);
        }
        h.finish().await;
    }
}

fn server_config(non_interactive: bool) -> naparnik_core::engine::EngineConfig {
    let mut config = config();
    config.server_tools = ServerToolsSettings {
        auto_accept: vec!["srv".into()],
        max_auto_accept_in_row: 2,
        always_ask: false,
    };
    config.non_interactive = non_interactive;
    config
}

/// Server results arrive without echoes; then the final answer.
fn server_results(ids: &[&str], final_uuid: &str) -> SseBuilder {
    let mut b = SseBuilder::new();
    let mut parent = "a1".to_owned();
    for (i, id) in ids.iter().enumerate() {
        let uuid = format!("r{i}");
        b = b
            .progress(id, "srv")
            .tool_message(&uuid, &parent, id, "srv", "ok", Some("{}"));
        parent = uuid;
    }
    b.assistant_start(final_uuid, &parent).assistant_final(
        final_uuid,
        &parent,
        "Готово.",
        &[],
        "stop",
        None,
    )
}

#[tokio::test]
async fn server_tool_auto_accept_up_to_the_limit_then_ask() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[
                ("s1", "srv", "{}"),
                ("s2", "srv", "{}"),
                ("s3", "srv", r#"{"q":3}"#),
                ("x1", "other_server_tool", "{}"),
                // Answering an approval resets the in-a-row counter: auto-accepted again.
                ("s4", "srv", "{}"),
            ],
        ))
        .expect_send(server_results(&["s1", "s2", "s3", "s4"], "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy(PermissionMode::Ask),
        server_config(false),
    )
    .await;

    h.input("проверь");
    let events = h.until(is_approval).await;
    assert_eq!(
        events.last(),
        Some(&Event::ApprovalRequested {
            request_id: 1,
            call_id: Some("s3".into()),
            kind: ApprovalKind::ServerToolLimit,
            summary: r#"srv {"q":3}"#.into(),
            risk: None,
            reason: Some(
                "серверные инструменты вызваны без вопроса 2 раз подряд - это предел. \
                 Продолжить (счёт начнётся заново) или остановить ход?"
                    .into()
            ),
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        })
    );
    for id in ["s1", "s2"] {
        assert!(events.contains(&Event::ToolCallFinished {
            call_id: id.into(),
            status: CallStatus::Accepted,
            output_preview: String::new(),
            missing: false,
        }));
    }
    assert!(events.contains(&Event::ToolCallStarted {
        call_id: "s1".into(),
        name: "srv".into(),
        summary: "srv {}".into(),
        kind: ToolKind::Server
    }));
    approve(&h, &events, Decision::Allow);
    // A tool not on the list is always asked.
    let events = h.until(is_approval).await;
    assert!(matches!(
        events.last(),
        Some(Event::ApprovalRequested { call_id: Some(id), kind: ApprovalKind::ServerTool, reason: None, .. }) if id == "x1"
    ));
    let comment = Some("не надо".into());
    approve(&h, &events, Decision::Deny { comment });
    let events = h.turn().await;

    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![
                result("s1", ToolStatus::Accepted, None),
                result("s2", ToolStatus::Accepted, None),
                result("s3", ToolStatus::Accepted, None),
                result("x1", ToolStatus::Rejected, Some("не надо")),
                result("s4", ToolStatus::Accepted, None),
            ]
        )
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::ServerToolProgress { name } if name == "srv"))
            .count(),
        4
    );
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            last_message_uuid: Some("a2".into()),
            denied_calls: 1,
            executed_calls: 4,
            stopped_by_user: false,
        })
    );
    h.finish().await;
}

#[tokio::test]
async fn server_tool_over_the_limit_non_interactive_is_rejected_and_the_counter_resets_per_turn() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[
                ("s1", "srv", "{}"),
                ("s2", "srv", "{}"),
                ("s3", "srv", "{}"),
            ],
        ))
        .expect_send(server_results(&["s1", "s2"], "a2"))
        .expect_send(
            SseBuilder::new()
                .user_echo("u2", Some("a2"))
                .assistant_start("a3", "u2")
                .assistant_final("a3", "u2", "", &[("s4", "srv", "{}")], "tool_calls", None),
        )
        .expect_send(
            SseBuilder::new()
                .tool_message("r9", "a3", "s4", "srv", "ok", Some("{}"))
                .assistant_start("a4", "r9")
                .assistant_final("a4", "r9", "Ок.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        edit_tools(&log),
        policy(PermissionMode::Ask),
        server_config(true),
    )
    .await;

    h.input("проверь");
    let events = h.turn().await;
    assert!(!events.iter().any(is_approval));
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![
                result("s1", ToolStatus::Accepted, None),
                result("s2", ToolStatus::Accepted, None),
                result("s3", ToolStatus::Rejected, Some(NON_INTERACTIVE)),
            ]
        )
    );
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            denied_calls: 1,
            executed_calls: 2,
            ..
        })
    ));

    // A new turn starts counting from zero.
    h.input("ещё");
    let events = h.turn().await;
    assert_eq!(
        h.sent()[3],
        tool_msg("a3", vec![result("s4", ToolStatus::Accepted, None)])
    );
    assert_eq!(h.sent()[2].parent_uuid.as_deref(), Some("a2"));
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            denied_calls: 0,
            executed_calls: 1,
            ..
        })
    ));
    h.finish().await;
}

/// Full-auto asks about a dangerous command (the reason names the danger); "always" for it runs
/// the call once and saves no rule.
#[tokio::test]
async fn a_dangerous_command_in_full_auto_is_asked_and_never_saved_as_a_rule() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "run_command", r#"{"command":"cargo test; rm -rf x"}"#)],
        ))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", "run_command", "ok", None)
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Готово.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let saved: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut config = config();
    let sink = Arc::clone(&saved);
    config.persist_rule = Some(Arc::new(move |rule| {
        sink.lock().unwrap().push(rule.to_owned());
        Ok(format!("сохранено: {rule}"))
    }));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        registry(vec![FakeTool::new("run_command", Risk::Execute, &log)]),
        policy(PermissionMode::FullAuto),
        config,
    )
    .await;
    h.input("почисти");
    let events = h.until(is_approval).await;
    assert!(
        matches!(
            events.last(),
            Some(Event::ApprovalRequested { kind: ApprovalKind::Tool, reason: Some(reason), .. })
                if reason == "опасная команда: удаление файлов"
        ),
        "{events:?}"
    );
    approve(&h, &events, Decision::AllowAlways);
    let events = h.turn().await;
    h.finish().await;
    assert!(saved.lock().unwrap().is_empty());
    assert!(
        !events.iter().any(|e| matches!(e, Event::Notice { .. })),
        "{events:?}"
    );
    assert_eq!(
        log.lines(),
        [
            "start run_command cargo test; rm -rf x",
            "end run_command cargo test; rm -rf x"
        ]
    );
}
