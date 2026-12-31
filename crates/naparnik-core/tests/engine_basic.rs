//! Engine turns without approvals: plain answer, tool rounds, ordering of parallel reads and
//! sequential edits, bad arguments, errors, the 409 retry and the preamble.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{FakeTool, Harness, Log, budget, config, policy, registry, result, tool_msg};
use naparnik_api::{ApiError, CompactStatus, ConversationParams, ErrorKind, ToolStatus};
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::PreambleSource;
use naparnik_core::preamble::PreambleFacts;
use naparnik_core::protocol::{CallStatus, Event, Op, Risk, ToolCallInfo, ToolKind};
use naparnik_testkit::{BackendCall, ScriptedBackend, ScriptedStream, SseBuilder};

fn read_tools(log: &Log) -> naparnik_core::tool::ToolRegistry {
    registry(vec![FakeTool::new("read_file", Risk::ReadOnly, log)])
}

/// User echo `u1`, assistant `a1` with `calls`, `finish_reason: tool_calls`.
fn calls_stream(user: &str, assistant: &str, calls: &[(&str, &str, &str)]) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, None)
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "", calls, "tool_calls", None)
}

#[tokio::test]
async fn plain_answer() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Готово."))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("Привет");
    let events = h.turn().await;

    assert_eq!(
        events,
        vec![
            Event::TurnStarted,
            Event::user("Привет".into()),
            Event::ConversationStarted {
                conversation_uuid: "conv-1".into()
            },
            Event::TextDelta {
                text: "Гот".into()
            },
            Event::TextDelta {
                text: "ово.".into()
            },
            Event::Usage {
                prompt_tokens: 1200,
                cached_tokens: 1024,
                completion_tokens: 30,
                context_tokens: 1230,
                max_context: 384000
            },
            Event::AssistantMessage {
                uuid: "a1".into(),
                text: "Готово.".into(),
                tool_calls: vec![],
                perhaps_cut: false,
            },
            Event::Budget {
                sliding_5h_percent: 12.5,
                weekly_percent: 3.0,
                sliding_5h_growth: None,
                weekly_growth: None,
            },
            Event::Status {
                context_percent: Some(1230.0 * 100.0 / 384000.0),
                sliding_5h_percent: Some(12.5),
                weekly_percent: Some(3.0),
                mode: PermissionMode::Ask,
            },
            Event::TurnCompleted {
                last_message_uuid: Some("a1".into()),
                denied_calls: 0,
                executed_calls: 0,
                stopped_by_user: false,
            },
        ]
    );
    assert_eq!(h.sent(), vec![h.user(None, "Привет")]);
    assert!(
        !h.sent()[0].tools.is_empty(),
        "user messages carry the tools"
    );
    assert_eq!(
        h.script.calls()[0],
        BackendCall::CreateConversation {
            params: ConversationParams::default()
        }
    );
    h.finish().await;
}

#[tokio::test]
async fn one_client_tool_round() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[("c1", "read_file", r#"{"path":"a.txt"}"#)],
        ))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", "read_file", "ok", Some("x"))
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Прочитал.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("Прочитай a.txt");
    let events = h.turn().await;

    assert_eq!(
        h.sent(),
        vec![
            h.user(None, "Прочитай a.txt"),
            tool_msg(
                "a1",
                vec![result("c1", ToolStatus::Ok, Some("read_file done a.txt"))]
            ),
        ]
    );
    assert!(events.contains(&Event::AssistantMessage {
        uuid: "a1".into(),
        text: String::new(),
        tool_calls: vec![ToolCallInfo {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"a.txt"}"#.into()
        }],
        perhaps_cut: false,
    }));
    assert!(events.contains(&Event::ToolCallStarted {
        call_id: "c1".into(),
        name: "read_file".into(),
        summary: "a.txt".into(),
        kind: ToolKind::Client
    }));
    assert!(events.contains(&Event::ToolCallFinished {
        call_id: "c1".into(),
        status: CallStatus::Ok,
        output_preview: "read_file done a.txt".into(),
        missing: false,
    }));
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            last_message_uuid: Some("a2".into()),
            denied_calls: 0,
            executed_calls: 1,
            stopped_by_user: false,
        })
    );
    assert_eq!(
        log.lines(),
        ["start read_file a.txt", "end read_file a.txt"]
    );
    h.finish().await;
}

#[tokio::test]
async fn parallel_read_only_tools_then_sequential_edits_in_call_order() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream(
            "u1",
            "a1",
            &[
                ("r1", "read_file", r#"{"path":"slow","delay_ms":300}"#),
                ("e1", "edit_file", r#"{"path":"one","delay_ms":30}"#),
                ("r2", "read_file", r#"{"path":"fast","delay_ms":10}"#),
                ("e2", "edit_file", r#"{"path":"two"}"#),
            ],
        ))
        .expect_send(
            SseBuilder::new()
                .assistant_start("a2", "t4")
                .assistant_final("a2", "t4", "Всё.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let log = Log::default();
    let tools = registry(vec![
        FakeTool::new("read_file", Risk::ReadOnly, &log),
        FakeTool::new("edit_file", Risk::Edit, &log),
    ]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config()).await;

    h.input("go");
    let events = h.turn().await;

    // Both reads start before either ends (concurrent); the fast one ends first; the edits run
    // after the reads, one after another, in call order.
    let lines = log.lines();
    let mut starts = lines[..2].to_vec();
    starts.sort();
    assert_eq!(
        starts,
        ["start read_file fast", "start read_file slow"],
        "{lines:?}"
    );
    assert_eq!(
        lines[2..],
        [
            "end read_file fast",
            "end read_file slow",
            "start edit_file one",
            "end edit_file one",
            "start edit_file two",
            "end edit_file two",
        ]
    );
    // One `role: tool` message, results in call order.
    assert_eq!(
        h.sent()[1],
        tool_msg(
            "a1",
            vec![
                result("r1", ToolStatus::Ok, Some("read_file done slow")),
                result("e1", ToolStatus::Ok, Some("edit_file done one")),
                result("r2", ToolStatus::Ok, Some("read_file done fast")),
                result("e2", ToolStatus::Ok, Some("edit_file done two")),
            ]
        )
    );
    assert_eq!(h.sent().len(), 2);
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted {
            executed_calls: 4,
            ..
        })
    ));
    h.finish().await;
}

#[tokio::test]
async fn invalid_json_arguments_give_an_error_result_without_approval() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream("u1", "a1", &[("c1", "edit_file", "{oops")]))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", "edit_file", "error", None)
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Не вышло.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let log = Log::default();
    let tools = registry(vec![FakeTool::new("edit_file", Risk::Edit, &log)]);
    // `ask` mode would ask for an edit: bad arguments must not get that far.
    let mut h = Harness::start(script, tools, policy(PermissionMode::Ask), config()).await;

    h.input("go");
    let events = h.turn().await;

    let sent = h.sent();
    let naparnik_api::OutgoingContent::ToolResults(results) = &sent[1].content else {
        panic!("not a tool message: {:?}", sent[1]);
    };
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].status, ToolStatus::Error);
    let content = results[0].content.as_deref().unwrap();
    assert!(
        content.starts_with("The call arguments are not JSON: "),
        "{content}"
    );
    assert!(content.contains("line 1"), "parser message: {content}");
    assert_eq!(sent[1].parent_uuid.as_deref(), Some("a1"));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequested { .. }))
    );
    assert!(log.lines().is_empty(), "the tool must not run");
    assert!(events.iter().any(|e| matches!(
        e,
        Event::ToolCallFinished {
            status: CallStatus::Error,
            ..
        }
    )));
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            last_message_uuid: Some("a2".into()),
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        })
    );
    h.finish().await;
}

#[tokio::test]
async fn error_mid_stream_ends_the_turn_and_the_next_input_works() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .text("a1", "Нач")
                .error("llm", "модель недоступна"),
        )
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("раз");
    let events = h.turn().await;
    match events.last() {
        Some(Event::Error { kind, message, .. }) => {
            assert_eq!(*kind, ErrorKind::Server);
            assert!(message.contains("модель недоступна"), "{message}");
        }
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::TurnCompleted { .. }))
    );

    h.input("два");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    // The program knows no later message: the next one is sent under the user echo, and the
    // service puts it behind what it kept.
    assert_eq!(
        h.sent(),
        vec![h.user(None, "раз"), h.user(Some("u1"), "два")]
    );
    h.finish().await;
}

#[tokio::test]
async fn decode_error_in_stream_is_a_warning_and_the_turn_goes_on() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .raw("data: {not json\n\n")
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "Ок.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("раз");
    let events = h.turn().await;
    assert!(
        events.iter().any(|e| matches!(e, Event::Warning { .. })),
        "{events:?}"
    );
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            last_message_uuid: Some("a1".into()),
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        })
    );
    h.finish().await;
}

#[tokio::test]
async fn conflict_409_is_retried_once_after_two_seconds() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send_err(ApiError::Http {
            status: 409,
            error_type: Some("conflict".into()),
            message: "генерация уже идёт".into(),
            retry_after: None,
        })
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."))
        .always_budget(Ok(budget()));
    let slept: Arc<Mutex<Vec<Duration>>> = Arc::default();
    let mut config = config();
    let record = Arc::clone(&slept);
    config.sleep = Arc::new(move |d| {
        record.lock().unwrap().push(d);
        Box::pin(async {})
    });
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        policy(PermissionMode::Ask),
        config,
    )
    .await;

    h.input("раз");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(*slept.lock().unwrap(), [Duration::from_secs(2)]);
    assert_eq!(h.sent(), vec![h.user(None, "раз"), h.user(None, "раз")]);
    h.finish().await;
}

#[tokio::test]
async fn conflict_409_twice_is_an_error() {
    let conflict = || ApiError::Http {
        status: 409,
        error_type: Some("conflict".into()),
        message: "генерация уже идёт".into(),
        retry_after: None,
    };
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send_err(conflict())
        .expect_send_err(conflict());
    let mut config = config();
    config.sleep = Arc::new(|_| Box::pin(async {}));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        policy(PermissionMode::Ask),
        config,
    )
    .await;

    h.input("раз");
    let events = h.turn().await;
    assert!(matches!(
        events.last(),
        Some(Event::Error {
            kind: ErrorKind::Conflict,
            ..
        })
    ));
    assert_eq!(h.sent().len(), 2);
    h.finish().await;
}

#[tokio::test]
async fn preamble_goes_with_the_first_message_and_after_compact_only() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Раз."))
        .expect_send(SseBuilder::answer("u2", "a2", "Два."))
        .expect_compact(Ok(CompactStatus::Finished))
        .expect_send(SseBuilder::answer("u3", "a3", "Три."))
        .always_budget(Ok(budget()));
    let mut config = config();
    let facts = PreambleFacts {
        os: "Linux x86_64".into(),
        shell: "sh (POSIX)".into(),
        cwd: common::ROOT.into(),
        project_root: common::ROOT.into(),
        date: "2026-12-18".into(),
        mode: PermissionMode::Ask,
        confirmations: naparnik_core::permissions::Confirmations::Normal,
        tools: vec!["read_file".into()],
        plan_tool: false,
        onec_roots: Vec::new(),
        sandbox: None,
        checks: false,
        // The engine passes the message the preamble goes with to the detector.
        reply_language: naparnik_core::config::ReplyLanguage::Detect,
        workmate: None,
    };
    config.preamble = PreambleSource::Build {
        facts: Box::new(facts),
        files: Vec::new(),
    };
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        // Confirmations off take effect only in full-auto: the preamble follows the policy.
        policy(PermissionMode::Ask)
            .with_confirmations(naparnik_core::permissions::Confirmations::SkipAll),
        config,
    )
    .await;

    let mut user_messages = Vec::new();
    for text in ["первый", "второй"] {
        h.input(text);
        user_messages.extend(h.turn().await);
    }
    h.send(Op::SetMode {
        mode: PermissionMode::FullAuto,
    });
    h.send(Op::Compact {
        instruction: String::new(),
    });
    assert_eq!(
        h.next().await,
        Event::Compacted {
            status: "compact_finished".into()
        }
    );
    h.input("третий");
    user_messages.extend(h.turn().await);

    let sent = h.sent();
    let text = |i: usize| match &sent[i].content {
        naparnik_api::OutgoingContent::Text(t) => t.clone(),
        other => panic!("not a user message: {other:?}"),
    };
    let first = text(0);
    assert!(first.starts_with("<naparnik_env>\n"), "{first}");
    assert!(first.ends_with("</naparnik_env>\n\nпервый"), "{first}");
    assert!(first.contains("ask"), "mode in the preamble: {first}");
    assert!(!first.contains("confirmations are off"), "{first}");
    assert!(
        first.contains("\n- Reply in Russian unless the user asks otherwise.\n"),
        "{first}"
    );
    assert_eq!(text(1), "второй");
    assert_eq!(sent[1].parent_uuid.as_deref(), Some("a1"));
    let third = text(2);
    assert!(third.starts_with("<naparnik_env>\n"), "{third}");
    assert!(third.ends_with("\n\nтретий"), "{third}");
    assert!(
        third.contains("full-auto, without confirmations (confirmations are off"),
        "the current mode, confirmations off: {third}"
    );
    assert_eq!(sent[2].parent_uuid.as_deref(), Some("a2"));
    assert!(h.script.calls().contains(&BackendCall::Compact {
        conversation: "conv-1".into(),
        instruction: String::new()
    }));
    // Front ends never see the preamble.
    let shown: Vec<_> = user_messages
        .iter()
        .filter_map(|e| match e {
            Event::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, ["первый", "второй", "третий"]);
    h.finish().await;
}

/// The instruction of `/review` is English: the program names the language to answer in, so the
/// model does not take the instruction for the user's latest message.
#[tokio::test]
async fn a_command_is_answered_in_the_language_of_the_user() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Раз."))
        .expect_send(SseBuilder::answer("u2", "a2", "Two."))
        .expect_send(SseBuilder::answer("u3", "a3", "Three."))
        .always_budget(Ok(budget()));
    let mut config = config();
    let facts = PreambleFacts {
        os: "Linux x86_64".into(),
        shell: "sh (POSIX)".into(),
        cwd: common::ROOT.into(),
        project_root: common::ROOT.into(),
        date: "2026-12-23".into(),
        mode: PermissionMode::Ask,
        confirmations: naparnik_core::permissions::Confirmations::Normal,
        tools: vec!["read_file".into()],
        plan_tool: false,
        onec_roots: Vec::new(),
        sandbox: None,
        checks: false,
        reply_language: naparnik_core::config::ReplyLanguage::Auto,
        workmate: None,
    };
    config.preamble = PreambleSource::Build {
        facts: Box::new(facts),
        files: Vec::new(),
    };
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        policy(PermissionMode::Ask),
        config,
    )
    .await;

    let command = |line: &str| match naparnik_core::slash::parse(line) {
        Some(naparnik_core::slash::Command::Prompt(message)) => message,
        other => panic!("{line}: {other:?}"),
    };
    let (review, commit) = (command("/review"), command("/commit"));
    for text in [review.as_str(), "Explain the change, please", &commit] {
        h.input(text);
        h.turn().await;
    }

    let sent = h.sent();
    let text = |i: usize| match &sent[i].content {
        naparnik_api::OutgoingContent::Text(t) => t.clone(),
        other => panic!("not a user message: {other:?}"),
    };
    let first = text(0);
    assert!(
        first.contains("\n- Reply in Russian unless the user asks otherwise.\n"),
        "{first}"
    );
    assert!(
        first.ends_with(&format!("{review}\n\n(Reply in Russian.)")),
        "{first}"
    );
    assert_eq!(text(2), format!("{commit}\n\n(Reply in English.)"));

    h.script
        .expect_create("conv-2")
        .expect_send(SseBuilder::answer("u4", "a4", "Four."));
    h.send(Op::NewConversation);
    h.input(&review);
    h.turn().await;
    let sent = h.script.sent();
    assert_eq!(sent[3].0, "conv-2");
    assert!(
        matches!(&sent[3].1.content, naparnik_api::OutgoingContent::Text(t)
            if t.ends_with(&format!("{review}\n\n(Reply in English.)")))
    );
    h.finish().await;
}

#[tokio::test]
async fn broken_connection_mid_stream_is_an_error_and_the_leaf_is_the_echo() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::sse(SseBuilder::answer("u1", "a1", "Ок.")).cut_after(2))
        .expect_get_conversation(Ok(()))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = Harness::start(
        script,
        read_tools(&log),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;
    h.input("раз");
    let events = h.turn().await;
    assert!(matches!(
        events.last(),
        Some(Event::Error {
            kind: ErrorKind::Network,
            ..
        })
    ));
    h.input("два");
    h.turn().await;
    assert_eq!(h.sent()[1].parent_uuid.as_deref(), Some("u1"));
    h.finish().await;
}

/// A stream that closes without an error and without an answer of the model is a cut connection,
/// not a finished turn: after the echo alone, after the progress of a server tool and after its
/// result.
#[tokio::test]
async fn a_stream_closed_without_an_answer_is_a_network_error() {
    const SERVER: &str = "mcp__knowledge-hub__Search_ITS";
    let call = || calls_stream("u1", "a1", &[("s1", SERVER, "{}")]);
    let progress = || SseBuilder::new().progress("s1", SERVER);
    let result = progress().tool_message("t1", "a1", "s1", SERVER, "ok", Some("{}"));
    let cases = [
        vec![SseBuilder::new().user_echo("u1", None)],
        vec![call(), progress()],
        vec![call(), result],
    ];
    for streams in cases {
        let script = ScriptedBackend::new();
        script.expect_create("conv-1").always_budget(Ok(budget()));
        for stream in streams {
            script.expect_send(stream);
        }
        script.expect_get_conversation(Ok(()));
        let tools = registry(Vec::new());
        let policy = policy(PermissionMode::FullAuto);
        let mut h = Harness::start(script, tools, policy, config()).await;
        h.input("вопрос");
        let events = h.turn().await;
        assert!(
            matches!(
                events.last(),
                Some(Event::Error { kind: ErrorKind::Network, message, .. })
                    if message.contains("ответ модели не пришёл")
            ),
            "{events:?}"
        );
        h.finish().await;
    }
}

#[tokio::test]
async fn start_warnings_are_events_before_session_started() {
    let script = ScriptedBackend::new();
    let mut config = config();
    config.start_warnings = vec!["журнал сессии не ведётся: \u{1b}[2J".to_owned()];
    let mut handle = naparnik_core::engine::Engine::spawn(
        script.shared(),
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        config,
    );
    let first = handle.events.recv().await.unwrap();
    assert_eq!(
        first,
        Event::Warning {
            message: "журнал сессии не ведётся: \u{1b}[2J".to_owned()
        }
    );
    assert!(matches!(
        handle.events.recv().await.unwrap(),
        Event::SessionStarted { .. }
    ));
    handle.ops.send(Op::Shutdown).unwrap();
    handle.task.await.unwrap();
}
