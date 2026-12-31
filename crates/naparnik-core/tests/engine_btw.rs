//! `/btw`: a question on a branch of its own. The conversation, its journal and a resume do not
//! know it; no tool runs; a failure or an interrupt changes nothing.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use common::{FakeTool, Harness, Log, budget, config, policy, registry};
use naparnik_api::{ApiError, CompactStatus, OutgoingContent, OutgoingMessage};
use naparnik_core::background::{Background, Job};
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::{Engine, PreambleSource, ResumeState};
use naparnik_core::protocol::{Decision, Event, Op, Risk};
use naparnik_core::rules::{Place, Rules};
use naparnik_core::session::{
    JournalWriter, PendingCall, SessionMeta, list_sessions, read_journal,
};
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

const QUESTION: &str = "а что такое регистр?";

async fn start(script: ScriptedBackend, log: &Log, data: &Path) -> Harness {
    let root = common::ROOT;
    let meta = SessionMeta::new(root.into(), root.into(), "http://test".to_owned());
    let mut config = config();
    config.journal = Some(Box::new(JournalWriter::create(data, &meta).unwrap()));
    let tools = registry(vec![FakeTool::new("read_file", Risk::ReadOnly, log)]);
    Harness::start(script, tools, policy(PermissionMode::Ask), config).await
}

fn btw(h: &Harness) {
    h.send(Op::Btw {
        text: QUESTION.into(),
    });
}

fn text_of(message: &OutgoingMessage) -> &str {
    match &message.content {
        OutgoingContent::Text(text) => text,
        OutgoingContent::ToolResults(_) => "",
    }
}

fn warned(events: &[Event], part: &str) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::Warning { message } if message.contains(part)))
}

#[tokio::test]
async fn the_conversation_and_its_journal_do_not_know_the_question() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Первый."))
        .expect_send(SseBuilder::answer("side-u", "side-a", "Сторонний ответ."))
        .expect_send(SseBuilder::answer("u2", "a2", "Второй."))
        .always_budget(Ok(budget()));
    let (log, data) = (Log::default(), tempfile::tempdir().unwrap());
    let mut h = start(script, &log, data.path()).await;
    h.input("раз");
    h.turn().await;
    btw(&h);
    let events = h.turn().await;
    assert_eq!(events.first(), Some(&Event::TurnStarted));
    let answered =
        |e: &Event| matches!(e, Event::AssistantMessage { text, .. } if text == "Сторонний ответ.");
    assert!(events.iter().any(answered), "{events:?}");
    let said =
        |e: &Event| matches!(e, Event::Notice { message } if message.contains("не остались"));
    assert!(events.iter().any(said), "{events:?}");
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { last_message_uuid: Some(l), .. }) if l == "a1"),
        "{events:?}"
    );
    h.input("два");
    h.turn().await;

    let sent = h.sent();
    assert_eq!(sent[1].parent_uuid.as_deref(), Some("a1"));
    assert!(sent[1].tools.is_empty());
    let asked = text_of(&sent[1]);
    assert!(asked.starts_with("(A side question"), "{asked}");
    assert!(asked.ends_with(QUESTION), "{asked}");
    assert_eq!(sent[2], h.user(Some("a1"), "два"));
    h.finish().await;

    let path = list_sessions(data.path())[0].path.clone();
    let raw = std::fs::read_to_string(&path).unwrap();
    for side in [QUESTION, "Сторонний", "side-", "\"btw\""] {
        assert!(!raw.contains(side), "{side}: {raw}");
    }
    let journal = read_journal(&path).unwrap();
    assert_eq!(journal.user_messages(), ["раз", "два"]);
    let resumed = ResumeState::from_journal(&journal).unwrap();
    assert_eq!(resumed.leaf_uuid.as_deref(), Some("a2"));
}

#[tokio::test]
async fn the_side_question_keeps_the_wait_for_live_display() {
    let wait = Some(std::time::Duration::from_secs(300));
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Первый."))
        .expect_send_err(ApiError::Http {
            status: 429,
            error_type: None,
            message: "slow".into(),
            retry_after: wait,
        })
        .always_budget(Ok(budget()));
    let (log, data) = (Log::default(), tempfile::tempdir().unwrap());
    let mut h = start(script, &log, data.path()).await;
    h.input("раз");
    h.turn().await;
    btw(&h);
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::Error { rate_limit: Some(limit), .. })
        if limit.wait == wait)
    );
    h.finish().await;
}

/// Neither a refused request, nor a broken stream, nor an interrupt moves the conversation.
#[tokio::test]
async fn a_failed_or_interrupted_question_changes_nothing() {
    let begun = || {
        SseBuilder::new()
            .user_echo("side-u", Some("a1"))
            .assistant_start("side-a", "side-u")
            .text("side-a", "Дум")
    };
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Первый."))
        .expect_send_err(ApiError::Http {
            status: 500,
            error_type: None,
            message: "сбой".into(),
            retry_after: None,
        })
        .expect_send(ScriptedStream::sse(begun()).cut_after(2))
        .expect_send(ScriptedStream::sse(begun()).hang())
        .expect_send(SseBuilder::answer("u2", "a2", "Второй."))
        .always_budget(Ok(budget()));
    let (log, data) = (Log::default(), tempfile::tempdir().unwrap());
    let mut h = start(script, &log, data.path()).await;
    h.input("раз");
    h.turn().await;
    for _ in 0..2 {
        btw(&h);
        let events = h.turn().await;
        assert!(matches!(events.last(), Some(Event::Error { .. })));
    }
    btw(&h);
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    h.send(Op::Interrupt);
    assert_eq!(h.turn().await, [Event::TurnInterrupted]);
    h.input("два");
    h.turn().await;
    assert_eq!(h.sent()[4], h.user(Some("a1"), "два"));
    h.finish().await;
}

#[tokio::test]
async fn a_tool_the_model_asks_for_is_not_run() {
    let calls = [("c1", "read_file", r#"{"path":"a.txt"}"#)];
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Первый."))
        .expect_send(
            SseBuilder::new()
                .user_echo("side-u", Some("a1"))
                .assistant_start("side-a", "side-u")
                .assistant_final("side-a", "side-u", "", &calls, "tool_calls", None),
        )
        .expect_send(SseBuilder::answer("u2", "a2", "Второй."))
        .always_budget(Ok(budget()));
    let (log, data) = (Log::default(), tempfile::tempdir().unwrap());
    let mut h = start(script, &log, data.path()).await;
    h.input("раз");
    h.turn().await;
    btw(&h);
    let events = h.turn().await;
    assert!(warned(&events, "вызов не выполнен"), "{events:?}");
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert!(log.lines().is_empty());
    h.input("два");
    h.turn().await;
    assert_eq!(h.sent()[2], h.user(Some("a1"), "два"));
    h.finish().await;
}

#[tokio::test]
async fn without_a_conversation_nothing_is_sent() {
    let (log, data) = (Log::default(), tempfile::tempdir().unwrap());
    let mut h = start(ScriptedBackend::new(), &log, data.path()).await;
    btw(&h);
    let events = h.turn().await;
    assert!(warned(&events, "ещё не начат"), "{events:?}");
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert!(h.script.calls().is_empty());
    h.finish().await;
}

/// What the next message carries besides its text is still there after a side question: the changed
/// rules, the end of a background command, the user's own command, the preamble after a compaction.
#[tokio::test]
async fn the_question_does_not_use_up_what_the_next_message_carries() {
    const ENV: &str = "<naparnik_env>env</naparnik_env>";
    const NOTE: &str = "[Background command 1 (npm test) ended: exit code: 1]";
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Первый."))
        .expect_send(SseBuilder::answer("side-u", "side-a", "Сторонний."))
        .expect_send(SseBuilder::answer("u2", "a2", "Второй."))
        .expect_compact(Ok(CompactStatus::Finished))
        .expect_send(SseBuilder::answer("side-u", "side-a", "Сторонний."))
        .expect_send(SseBuilder::answer("u3", "a3", "Третий."))
        .always_budget(Ok(budget()));
    let project = tempfile::tempdir().unwrap();
    let rule_file = project.path().join("AGENTS.md");
    std::fs::write(&rule_file, "Старое правило").unwrap();
    let (rules, _) = Rules::open(Place {
        project_root: project.path().to_path_buf(),
        cwd: project.path().to_path_buf(),
        user_config_dir: project.path().join("config"),
        ..Place::default()
    });
    let background = Background::default();
    let mut config = config();
    config.preamble = PreambleSource::Text(ENV.to_owned());
    config.rules = Some(Arc::new(rules));
    config.background = background.clone();
    let log = Log::default();
    let tools = registry(vec![FakeTool::new("run_command", Risk::Execute, &log)]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::Ask), config).await;
    h.input("раз");
    h.turn().await;

    std::fs::write(&rule_file, "Новое правило").unwrap();
    let job = Job::new("npm test", Instant::now());
    background.add(&job).unwrap();
    job.finish("exit code: 1");
    h.send(Op::UserCommand {
        command: "echo 7".into(),
    });
    h.turn().await;
    btw(&h);
    h.turn().await;
    h.input("два");
    h.turn().await;
    h.send(Op::Compact {
        instruction: String::new(),
    });
    h.until(|e| matches!(e, Event::Compacted { .. })).await;
    btw(&h);
    h.turn().await;
    h.input("три");
    h.turn().await;

    let sent = h.sent();
    let second = text_of(&sent[2]);
    for part in ["Новое правило", NOTE, "$ echo 7\n"] {
        assert!(second.contains(part), "{part}: {second}");
    }
    let third = text_of(&sent[4]);
    assert!(third.starts_with(ENV), "{third}");
    assert!(!third.contains("$ echo 7"), "{third}");
    h.finish().await;
}

/// At the stop threshold of the key's limit the question waits for the user's consent.
#[tokio::test]
async fn at_the_threshold_of_the_key_limit_the_question_is_asked_about() {
    let mut spent = budget();
    if let Some(limit) = &mut spent.limits.sliding_5h {
        limit.used_percent = 98.0;
    }
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Первый."))
        .expect_send(SseBuilder::answer("side-u", "side-a", "Сторонний."))
        .always_budget(Ok(spent));
    let (log, data) = (Log::default(), tempfile::tempdir().unwrap());
    let mut h = start(script, &log, data.path()).await;
    h.input("раз");
    h.turn().await;
    for (decision, sent) in [(Decision::Deny { comment: None }, 1), (Decision::Allow, 2)] {
        btw(&h);
        let events = h
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        assert_eq!(h.sent().len(), 1, "nothing is sent before the answer");
        h.send(Op::Approval {
            request_id: Harness::request_id(&events),
            decision,
        });
        let events = h.turn().await;
        let completed = matches!(events.last(), Some(Event::TurnCompleted { .. }));
        assert_eq!(completed, sent == 2, "{events:?}");
        assert_eq!(h.sent().len(), sent);
    }
    h.finish().await;
}

/// The server would close the calls of the leaf itself, so the question is not sent.
#[tokio::test]
async fn with_unanswered_calls_nothing_is_sent() {
    let script = ScriptedBackend::new();
    script.expect_get_conversation(Ok(()));
    let mut config = config();
    config.resume = Some(ResumeState {
        context: Default::default(),
        conversation_uuid: "conv-1".into(),
        leaf_uuid: Some("a1".into()),
        pending_calls: vec![PendingCall {
            id: "c1".into(),
            name: "read_file".into(),
        }],
        preamble_due: false,
        last_usage: None,
        title: None,
        extra_dirs: Vec::new(),
        title_by_user: false,
        stopped: None,
    });
    let tools = registry(Vec::new());
    let engine = Engine::spawn(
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
    assert!(matches!(h.next().await, Event::SessionStarted { .. }));
    btw(&h);
    let events = h.turn().await;
    assert!(warned(&events, "посреди вызова инструмента"), "{events:?}");
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert!(h.sent().is_empty());
    h.finish().await;
}
