//! Naparnik's own tools over the synthetic streams: the display name and summary of each call and
//! result, the session title from `RenameChat`, the built-in auto-accept list (also in `plan`
//! mode) and the in-a-row limit question (continue / stop the turn).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use common::{Harness, budget, config, policy, registry};
use naparnik_api::ToolStatus;
use naparnik_core::config::{HookEvent, PermissionMode, ServerToolsSettings};
use naparnik_core::engine::{EngineConfig, ResumeState};
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::protocol::{ApprovalKind, CallStatus, Decision, Event, Op, ToolKind};
use naparnik_core::sandbox::Refusal;
use naparnik_core::session::{JournalWriter, SessionMeta, SessionState, list_sessions};
use naparnik_core::tool::ToolContext;
use naparnik_testkit::fixtures::server_tools as fx;
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

/// Refusals go to the model in English; the screen shows them in Russian.
const USER_DENIED: &str = "The user refused to run this call";
const STOP: &str = "Turn stopped: the limit of server tool calls in a row without confirmation \
                    was reached and the user did not allow going on";
const STOP_SCREEN: &str = "Ход остановлен: достигнут предел серверных инструментов подряд без \
                           подтверждения, пользователь не разрешил продолжать";

fn is_approval(e: &Event) -> bool {
    matches!(e, Event::ApprovalRequested { .. })
}

/// One turn over a captured scenario with the built-in server-tool settings; a call that is
/// asked about (the web fetch) is allowed. Returns the turn's events.
async fn replay(streams: [&'static [u8]; 2], config: EngineConfig) -> Vec<Event> {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::new(streams[0]))
        .expect_send(ScriptedStream::new(streams[1]))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    h.input("проба");
    let mut events = Vec::new();
    loop {
        let event = h.next().await;
        let done = matches!(event, Event::TurnCompleted { .. } | Event::Error { .. });
        if let Event::ApprovalRequested { request_id, .. } = &event {
            h.send(Op::Approval {
                request_id: *request_id,
                decision: Decision::Allow,
            });
        }
        events.push(event);
        if done {
            break;
        }
    }
    h.finish().await;
    events
}

/// `(name, summary)` of the server call started in `events` and `(status, summary)` of its result.
fn call_and_result(events: &[Event]) -> ((String, String), (CallStatus, String)) {
    let started = events
        .iter()
        .rev()
        .find_map(|e| match e {
            Event::ToolCallStarted {
                name,
                summary,
                kind: ToolKind::Server,
                ..
            } => Some((name.clone(), summary.clone())),
            _ => None,
        })
        .expect("a server call");
    let result = events
        .iter()
        .find_map(|e| match e {
            Event::ServerToolResult {
                name,
                status,
                summary,
                ..
            } if *name == started.0 => Some((*status, summary.clone())),
            _ => None,
        })
        .expect("its result");
    (started, result)
}

#[tokio::test]
async fn each_known_tool_has_a_name_and_summaries_from_the_streams() {
    let cases: [(&str, [&[u8]; 2], &str, &str); 5] = [
        (
            "mcp__syntax-checker__validate",
            fx::SYNTAX_ERRORS,
            "Проверка синтаксиса 1С: 7 строк: Функция Разность(Х, У)",
            "ошибок: 2, первая: строка 2: Синтаксическая ошибка: после знака операции нужно \
             выражение (число, строка или переменная)",
        ),
        (
            "mcp__knowledge-hub__Search_ITS",
            fx::ITS_SEARCH,
            "Поиск по ИТС: \"Как оформить комментарий к экспортной процедуре\"",
            "найдено: 6 - ОписаниеПроцедуры; Пример стандарта: оформление комментариев; \
             ШаблонКомментария",
        ),
        (
            "mcp__knowledge-hub__Fetch_ITS",
            fx::ITS_FETCH,
            "Документ ИТС: its-example-001-hdoc",
            "Пример стандарта: оформление комментариев, строки 1–48 из 48",
        ),
        (
            "mcp__web__fetch",
            fx::WEB_FETCH,
            "Загрузка веб-страницы: https://example.org/demo",
            "135 симв.: Demo notes page. It exists only so that offline tests have something to \
             fetch; nothing here is real, so do not watch it or build on it.",
        ),
        (
            "RenameChat",
            fx::RENAME_CHAT,
            "Переименование диалога: \"Черновик заголовка\"",
            "Диалог переименован: Черновик заголовка",
        ),
    ];
    for (name, streams, call, result) in cases {
        let events = replay(streams, config()).await;
        let ((started, summary), (status, got)) = call_and_result(&events);
        assert_eq!(started, name);
        assert_eq!(summary, call, "{name}");
        assert_eq!(status, CallStatus::Ok, "{name}");
        assert_eq!(got, result, "{name}");
    }
}

#[tokio::test]
async fn rename_chat_sets_the_session_title_in_the_journal_and_the_list() {
    let data = tempfile::tempdir().unwrap();
    let meta = SessionMeta::new(
        common::ROOT.into(),
        common::ROOT.into(),
        "http://test".to_owned(),
    );
    let writer = JournalWriter::create(data.path(), &meta).unwrap();
    let mut config = config();
    config.journal = Some(Box::new(writer));
    let events = replay(fx::RENAME_CHAT, config).await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));

    let sessions = list_sessions(data.path());
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title(), Some("Черновик заголовка"));
    // A resume keeps the title in the state lines it writes.
    let state = sessions[0].last_state.clone().unwrap();
    let resume = ResumeState::from_state(&state).unwrap();
    assert_eq!(resume.title.as_deref(), Some("Черновик заголовка"));
}

#[tokio::test]
async fn a_failed_rename_does_not_set_a_title() {
    let state = |title: Option<&str>| SessionState {
        unconfirmed_calls: Vec::new(),
        conversation_uuid: Some("c".into()),
        leaf_uuid: None,
        pending_calls: Vec::new(),
        preamble_due: false,
        mode: PermissionMode::Ask,
        title: title.map(str::to_owned),
        extra_dirs: Vec::new(),
    };
    // The title is optional in the journal: a state line without it reads back as `None`.
    let line = serde_json::to_string(&state(None)).unwrap();
    assert!(!line.contains("title"), "{line}");
    let back: SessionState = serde_json::from_str(&line).unwrap();
    assert_eq!(back.title, None);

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
                    &[("r1", "RenameChat", r#"{"title":"Т"}"#)],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(
            SseBuilder::new()
                .tool_message(
                    "t1",
                    "a1",
                    "r1",
                    "RenameChat",
                    "error",
                    Some("Диалог переименован: Т"),
                )
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Нет.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let data = tempfile::tempdir().unwrap();
    let meta = SessionMeta::new(
        common::ROOT.into(),
        common::ROOT.into(),
        "http://test".to_owned(),
    );
    let mut config = config();
    config.journal = Some(Box::new(JournalWriter::create(data.path(), &meta).unwrap()));
    let mut h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    h.input("переименуй");
    let events = h.turn().await;
    h.finish().await;
    assert!(events.contains(&Event::ServerToolResult {
        call_id: "r1".into(),
        name: "RenameChat".into(),
        status: CallStatus::Error,
        summary: "Диалог переименован: Т".into(),
    }));
    assert_eq!(list_sessions(data.path())[0].title(), None);
}

#[tokio::test]
async fn a_new_conversation_drops_the_title() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::new(fx::RENAME_CHAT[0]))
        .expect_send(ScriptedStream::new(fx::RENAME_CHAT[1]))
        .expect_create("conv-2")
        .expect_send(
            SseBuilder::new()
                .user_echo("u9", None)
                .assistant_start("a9", "u9")
                .assistant_final("a9", "u9", "Да.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let data = tempfile::tempdir().unwrap();
    let meta = SessionMeta::new(
        common::ROOT.into(),
        common::ROOT.into(),
        "http://test".to_owned(),
    );
    let mut config = config();
    config.journal = Some(Box::new(JournalWriter::create(data.path(), &meta).unwrap()));
    let mut h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    h.input("переименуй");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(
        list_sessions(data.path())[0].title(),
        Some("Черновик заголовка")
    );
    // `/new`: the state line written right away has no title any more.
    h.send(Op::NewConversation);
    h.input("дальше");
    let events = h.turn().await;
    assert!(events.contains(&Event::ConversationStarted {
        conversation_uuid: "conv-2".into()
    }));
    h.finish().await;
    let state = list_sessions(data.path())[0].last_state.clone().unwrap();
    assert_eq!(state.conversation_uuid.as_deref(), Some("conv-2"));
    assert_eq!(state.title, None);
}

/// A resumed session brings its title; `/new` starts a conversation without it.
#[tokio::test]
async fn a_conversation_started_after_a_resume_has_no_title() {
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_create("conv-2")
        .expect_send(
            SseBuilder::new()
                .user_echo("u9", None)
                .assistant_start("a9", "u9")
                .assistant_final("a9", "u9", "Да.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let data = tempfile::tempdir().unwrap();
    let meta = SessionMeta::new(
        common::ROOT.into(),
        common::ROOT.into(),
        "http://test".to_owned(),
    );
    let mut config = config();
    config.journal = Some(Box::new(JournalWriter::create(data.path(), &meta).unwrap()));
    config.resume = Some(ResumeState {
        context: Default::default(),
        conversation_uuid: "conv-1".into(),
        leaf_uuid: Some("a1".into()),
        pending_calls: Vec::new(),
        preamble_due: false,
        last_usage: None,
        title: Some("Старое".into()),
        extra_dirs: Vec::new(),
        title_by_user: false,
        stopped: None,
    });
    let tools = registry(Vec::new());
    let engine = naparnik_core::engine::Engine::spawn(
        script.shared(),
        tools.clone(),
        policy(PermissionMode::Ask),
        config,
    );
    let mut h = Harness {
        script,
        engine,
        tools,
    };
    assert!(matches!(
        h.next().await,
        Event::SessionStarted {
            conversation_uuid: Some(_),
            ..
        }
    ));
    h.send(Op::NewConversation);
    h.input("заново");
    let events = h.turn().await;
    h.finish().await;
    assert!(events.contains(&Event::ConversationStarted {
        conversation_uuid: "conv-2".into()
    }));
    let state = list_sessions(data.path())[0].last_state.clone().unwrap();
    assert_eq!(state.title, None);
}

const ALL_TOOLS: [&str; 5] = [
    "mcp__syntax-checker__validate",
    "mcp__knowledge-hub__Search_ITS",
    "mcp__knowledge-hub__Fetch_ITS",
    "RenameChat",
    "mcp__web__fetch",
];

/// The built-in config (the engine's defaults come from `Settings::default()`): the four
/// read-only tools are accepted without a question in `mode`, the web fetch is asked about.
async fn built_in_auto_accept(mode: PermissionMode) {
    let calls: Vec<(String, &str, &str)> = ALL_TOOLS
        .iter()
        .enumerate()
        .map(|(i, name)| (format!("s{i}"), *name, "{}"))
        .collect();
    let refs: Vec<(&str, &str, &str)> =
        calls.iter().map(|(i, n, a)| (i.as_str(), *n, *a)).collect();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &refs, "tool_calls", None),
        )
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(script, registry(Vec::new()), policy(mode), config()).await;
    h.input("проверь");
    let events = h.until(is_approval).await;
    let accepted: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolCallFinished {
                call_id,
                status: CallStatus::Accepted,
                ..
            } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(accepted, ["s0", "s1", "s2", "s3"], "{mode:?}");
    assert!(
        matches!(
            events.last(),
            Some(Event::ApprovalRequested { call_id: Some(id), kind: ApprovalKind::ServerTool, .. })
                if id == "s4"
        ),
        "{mode:?}: {events:?}"
    );
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    h.turn().await;
    h.finish().await;
}

#[tokio::test]
async fn built_in_config_auto_accepts_exactly_the_read_only_tools() {
    built_in_auto_accept(PermissionMode::Ask).await;
}

#[tokio::test]
async fn plan_mode_keeps_the_read_only_server_tools_allowed() {
    built_in_auto_accept(PermissionMode::Plan).await;
}

fn limit_config() -> EngineConfig {
    let mut config = config();
    config.server_tools = ServerToolsSettings {
        auto_accept: vec!["srv".into()],
        max_auto_accept_in_row: 1,
        always_ask: false,
    };
    config
}

fn two_calls() -> SseBuilder {
    SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final(
            "a1",
            "u1",
            "",
            &[("s1", "srv", "{}"), ("s2", "srv", "{}")],
            "tool_calls",
            None,
        )
}

#[tokio::test]
async fn limit_question_stop_closes_the_calls_and_ends_the_turn() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(two_calls())
        // The closing message (no generation): the server answers with the echo only.
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "s1", "srv", "rejected", None))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        limit_config(),
    )
    .await;
    h.input("проверь");
    let events = h.until(is_approval).await;
    let Some(Event::ApprovalRequested {
        call_id,
        kind,
        reason,
        ..
    }) = events.last()
    else {
        panic!("{events:?}")
    };
    assert_eq!(call_id.as_deref(), Some("s2"));
    assert_eq!(*kind, ApprovalKind::ServerToolLimit);
    assert_eq!(
        reason.as_deref(),
        Some(
            "серверные инструменты вызваны без вопроса 1 раз подряд - это предел. \
             Продолжить (счёт начнётся заново) или остановить ход?"
        )
    );
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    let events = h.turn().await;
    h.finish().await;

    assert_eq!(closed_with_stop(&events), 2);
    assert!(matches!(
        events.last(),
        Some(Event::TurnCompleted { denied_calls, stopped_by_user: true, .. }) if *denied_calls >= 1
    ));
}

/// Counts the calls closed as rejected with the stop comment.
fn closed_with_stop(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| {
            matches!(e, Event::ToolCallFinished { status: CallStatus::Rejected, output_preview, .. }
                if output_preview == STOP_SCREEN)
        })
        .count()
}

#[tokio::test]
async fn limit_question_stop_sends_rejected_results_without_generation() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(two_calls())
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "s1", "srv", "rejected", None))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        limit_config(),
    )
    .await;
    h.input("проверь");
    let events = h.until(is_approval).await;
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    h.turn().await;
    let sent = h.sent();
    h.finish().await;
    let closing = &sent[1];
    let expected = common::tool_msg(
        "a1",
        vec![
            common::result("s1", ToolStatus::Rejected, Some(STOP)),
            common::result("s2", ToolStatus::Rejected, Some(STOP)),
        ],
    )
    .without_generation();
    assert_eq!(closing, &expected);
}

#[tokio::test]
async fn limit_question_continue_accepts_and_resets_the_count() {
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
                    &[
                        ("s1", "srv", "{}"),
                        ("s2", "srv", "{}"),
                        ("s3", "srv", "{}"),
                    ],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        limit_config(),
    )
    .await;
    h.input("проверь");
    let events = h.until(is_approval).await;
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Allow,
    });
    // s2 accepted by the answer, s3 auto-accepted again (the count started over), then the
    // limit asks for s4 - there is none: the turn completes.
    let events = h.turn().await;
    let sent = h.sent();
    h.finish().await;
    assert!(!events.iter().any(is_approval), "{events:?}");
    assert_eq!(
        sent[1],
        common::tool_msg(
            "a1",
            vec![
                common::result("s1", ToolStatus::Accepted, None),
                common::result("s2", ToolStatus::Accepted, None),
                common::result("s3", ToolStatus::Accepted, None),
            ]
        )
    );
}

async fn start_two_calls(config: EngineConfig) -> Harness {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(two_calls())
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."))
        .always_budget(Ok(budget()));
    let h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    h.input("проверь");
    h
}

struct RefuseFirst(AtomicBool);

#[async_trait]
impl HookRunner for RefuseFirst {
    fn wants(&self, event: HookEvent, tool: Option<&str>) -> bool {
        event == HookEvent::BeforeTool && tool == Some("srv")
    }

    async fn run(&self, _: HookCall, _: &ToolContext) -> HookAnswer {
        let refusal = self.0.swap(false, Ordering::Relaxed).then(|| Refusal {
            model: "Skip this call".into(),
            screen: "Пропустить вызов".into(),
        });
        HookAnswer {
            refusal,
            ..HookAnswer::default()
        }
    }
}

#[tokio::test]
async fn a_hook_refusal_leaves_the_automatic_acceptance_for_the_next_call() {
    let mut config = limit_config();
    config.hooks = Some(Arc::new(RefuseFirst(AtomicBool::new(true))));
    let mut h = start_two_calls(config).await;
    let events = h
        .until(|e| is_approval(e) || matches!(e, Event::TurnCompleted { .. } | Event::Error { .. }))
        .await;
    assert!(!events.iter().any(is_approval), "{events:?}");
    h.finish().await;
    let results: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolCallFinished {
                call_id, status, ..
            } => Some((call_id.as_str(), *status)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        [("s1", CallStatus::Rejected), ("s2", CallStatus::Accepted)]
    );
}

#[tokio::test]
async fn a_positive_limit_offers_to_remember_the_server_tool_for_the_session() {
    let mut config = limit_config();
    config.server_tools.auto_accept.clear();
    let mut h = start_two_calls(config).await;
    let events = h.until(is_approval).await;
    let Some(Event::ApprovalRequested {
        kind: ApprovalKind::ServerTool,
        always,
        ..
    }) = events.last()
    else {
        panic!("{events:?}")
    };
    assert_eq!(always.as_deref(), Some("srv"));
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::AllowAlways,
    });
    let events = h.turn().await;
    h.finish().await;
    assert!(events.iter().any(|e| matches!(
        e,
        Event::ToolCallFinished { call_id, status: CallStatus::Accepted, .. } if call_id == "s2"
    )));
}

/// `max_auto_accept_in_row = 0`: nothing is accepted without a question, and the question is
/// the ordinary one for every listed call (a "no" rejects the call; the turn goes on).
#[tokio::test]
async fn zero_limit_asks_the_ordinary_question_for_every_call() {
    let mut config = limit_config();
    config.server_tools.max_auto_accept_in_row = 0;
    let mut h = start_two_calls(config).await;
    let mut kinds = Vec::new();
    for decision in [Decision::Allow, Decision::Deny { comment: None }] {
        let events = h.until(is_approval).await;
        let Some(Event::ApprovalRequested {
            call_id,
            kind,
            always,
            ..
        }) = events.last()
        else {
            panic!("{events:?}")
        };
        assert!(always.is_none());
        kinds.push((call_id.clone(), *kind));
        h.send(Op::Approval {
            request_id: Harness::request_id(&events),
            decision,
        });
    }
    let events = h.turn().await;
    let sent = h.sent();
    h.finish().await;
    assert_eq!(
        kinds,
        [
            (Some("s1".to_owned()), ApprovalKind::ServerTool),
            (Some("s2".to_owned()), ApprovalKind::ServerTool),
        ]
    );
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    assert_eq!(
        sent[1],
        common::tool_msg(
            "a1",
            vec![
                common::result("s1", ToolStatus::Accepted, None),
                common::result("s2", ToolStatus::Rejected, Some(USER_DENIED)),
            ]
        )
    );
}

/// `--yolo` (confirmations off in full-auto): the web fetch (not in the auto-accept list) and
/// calls past the in-a-row limit are accepted without a question, also without an interface
/// (`exec`); in another mode the switch has no effect.
#[tokio::test]
async fn skip_all_accepts_every_server_tool_without_a_question() {
    use naparnik_core::permissions::Confirmations;
    let yolo = || policy(PermissionMode::FullAuto).with_confirmations(Confirmations::SkipAll);

    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::new(fx::WEB_FETCH[0]))
        .expect_send(ScriptedStream::new(fx::WEB_FETCH[1]))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.non_interactive = true;
    let mut h = Harness::start(script, registry(Vec::new()), yolo(), config).await;
    h.input("проба");
    let events = h.turn().await;
    h.finish().await;
    assert!(!events.iter().any(is_approval), "{events:?}");
    let ((name, _), (status, _)) = call_and_result(&events);
    assert_eq!(name, "mcp__web__fetch");
    assert_eq!(status, CallStatus::Ok);
    assert!(
        matches!(
            events.last(),
            Some(Event::TurnCompleted {
                denied_calls: 0,
                ..
            })
        ),
        "{events:?}"
    );

    // Two listed calls with a limit of one in a row: both accepted, no limit question.
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(two_calls())
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(script, registry(Vec::new()), yolo(), limit_config()).await;
    h.input("проверь");
    let events = h.turn().await;
    let sent = h.sent();
    h.finish().await;
    assert!(!events.iter().any(is_approval), "{events:?}");
    assert_eq!(
        sent[1],
        common::tool_msg(
            "a1",
            vec![
                common::result("s1", ToolStatus::Accepted, None),
                common::result("s2", ToolStatus::Accepted, None),
            ]
        )
    );

    // The switch in another mode: the limit question as usual.
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(two_calls())
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "s1", "srv", "rejected", None))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        registry(Vec::new()),
        policy(PermissionMode::Ask).with_confirmations(Confirmations::SkipAll),
        limit_config(),
    )
    .await;
    h.input("проверь");
    let events = h.until(is_approval).await;
    assert!(
        matches!(
            events.last(),
            Some(Event::ApprovalRequested {
                kind: ApprovalKind::ServerToolLimit,
                ..
            })
        ),
        "{events:?}"
    );
    h.send(Op::Approval {
        request_id: Harness::request_id(&events),
        decision: Decision::Deny { comment: None },
    });
    h.turn().await;
    h.finish().await;
}
