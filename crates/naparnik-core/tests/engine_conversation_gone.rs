//! The service answers 404 to a request of the running session's conversation: the user's message
//! goes to a new conversation once, results of tool calls do not.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{FakeTool, Harness, Log, ROOT, budget, config, policy, registry, result, tool_msg};
use naparnik_api::{ApiError, ErrorKind, ToolStatus};
use naparnik_core::config::{CompactSettings, PermissionMode, Ratio};
use naparnik_core::engine::ResumeState;
use naparnik_core::protocol::{Event, Op, Risk};
use naparnik_core::rewind::points;
use naparnik_core::session::{JournalWriter, SessionMeta, list_journal_files, read_journal};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{BackendCall, ScriptedBackend, SseBuilder};
use serde_json::json;

fn gone() -> ApiError {
    ApiError::Http {
        status: 404,
        error_type: Some("resource_not_found".into()),
        message: "Conversation not found".into(),
    }
}

/// The model asks to edit a file.
fn edit_call() -> SseBuilder {
    SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final(
            "a1",
            "u1",
            "",
            &[("c1", "edit_file", r#"{"path":"a.txt"}"#)],
            "tool_calls",
            None,
        )
}

fn answer_under(parent: &str, user: &str, assistant: &str) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, Some(parent))
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "Ок.", &[], "stop", None)
}

fn warnings(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Warning { message } => Some(message.as_str()),
            _ => None,
        })
        .collect()
}

fn count(events: &[Event], pred: impl Fn(&Event) -> bool) -> usize {
    events.iter().filter(|e| pred(e)).count()
}

fn created(h: &Harness) -> usize {
    let calls = h.script.calls();
    let create = |c: &&BackendCall| matches!(c, BackendCall::CreateConversation { .. });
    calls.iter().filter(create).count()
}

async fn start(script: ScriptedBackend, tools: ToolRegistry) -> Harness {
    Harness::start(script, tools, policy(PermissionMode::FullAuto), config()).await
}

/// The conversations the messages went to, in order.
fn conversations(h: &Harness) -> Vec<String> {
    h.script.sent().into_iter().map(|(c, _)| c).collect()
}

fn completed(events: &[Event]) -> bool {
    matches!(events.last(), Some(Event::TurnCompleted { .. }))
}

#[tokio::test]
async fn a_user_message_goes_to_a_new_conversation_with_one_notice() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Привет."))
        .expect_send_err(gone())
        .expect_create("conv-2")
        .expect_send(SseBuilder::answer("u2", "a2", "Новый ответ."))
        .expect_send(answer_under("a2", "u3", "a3"))
        .always_budget(Ok(budget()));
    let mut h = start(script, ToolRegistry::new()).await;
    h.input("привет");
    h.turn().await;

    h.input("ещё");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    let shown = warnings(&events);
    assert_eq!(shown.len(), 1, "{events:?}");
    assert!(shown[0].contains("диалог не найден"), "{shown:?}");
    assert!(shown[0].contains("не помнит"), "{shown:?}");
    assert!(events.contains(&Event::ConversationStarted {
        conversation_uuid: "conv-2".into()
    }));
    let messages = count(&events, |e| matches!(e, Event::UserMessage { .. }));
    assert_eq!(messages, 1, "{events:?}");

    // The session goes on in the new conversation.
    h.input("дальше");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    assert_eq!(warnings(&events), Vec::<&str>::new());
    let sent = h.script.sent();
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[1], ("conv-1".into(), h.user(Some("a1"), "ещё")));
    assert_eq!(sent[2], ("conv-2".into(), h.user(None, "ещё")));
    assert_eq!(sent[3], ("conv-2".into(), h.user(Some("a2"), "дальше")));
    h.finish().await;
}

#[tokio::test]
async fn tool_results_end_the_turn_and_the_next_message_starts_a_conversation() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(edit_call())
        .expect_send_err(gone())
        .always_budget(Ok(budget()));
    let tools = registry(vec![FakeTool::new(
        "edit_file",
        Risk::Edit,
        &Log::default(),
    )]);
    let mut h = start(script, tools).await;
    h.input("поправь");
    let events = h.turn().await;
    let told = |e: &Event| {
        matches!(e, Event::ResumeFailed { conversation_uuid, kind: ErrorKind::NotFound, message }
            if conversation_uuid == "conv-1" && message.contains("ход остановлен"))
    };
    assert_eq!(count(&events, told), 1, "{events:?}");
    let not_found = |e: &Event| {
        matches!(
            e,
            Event::Error {
                kind: ErrorKind::NotFound,
                ..
            }
        )
    };
    assert!(events.last().is_some_and(not_found), "{events:?}");
    assert_eq!(created(&h), 1);
    assert_eq!(conversations(&h), ["conv-1", "conv-1"]);

    h.script
        .expect_create("conv-2")
        .expect_send(SseBuilder::answer("u2", "a2", "Новый ответ."));
    h.input("дальше");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    let sent = h.script.sent();
    assert_eq!(sent.len(), 3);
    let done = result("c1", ToolStatus::Ok, Some("edit_file done a.txt"));
    assert_eq!(sent[1].1, tool_msg("a1", vec![done]));
    assert_eq!(sent[2], ("conv-2".into(), h.user(None, "дальше")));
    h.finish().await;
}

#[tokio::test]
async fn a_new_conversation_that_fails_too_is_one_error_without_a_loop() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Привет."))
        .expect_send_err(gone())
        .expect_create("conv-2")
        .expect_send_err(gone())
        .always_budget(Ok(budget()));
    let mut h = start(script, ToolRegistry::new()).await;
    h.input("привет");
    h.turn().await;
    h.input("ещё");
    let events = h.turn().await;
    let errors = count(&events, |e| matches!(e, Event::Error { .. }));
    assert_eq!(errors, 1, "{events:?}");
    assert_eq!(warnings(&events).len(), 1, "{events:?}");
    assert_eq!(created(&h), 2);
    assert_eq!(conversations(&h), ["conv-1", "conv-1", "conv-2"]);
    h.finish().await;
}

/// The calls an interrupt left open are closed before the next message: that request gets the 404.
#[tokio::test]
async fn a_message_after_an_interrupt_goes_to_a_new_conversation_without_the_old_calls() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(edit_call())
        .expect_send_err(gone())
        .expect_send_err(gone())
        .expect_create("conv-2")
        .expect_send(SseBuilder::answer("u2", "a2", "Новый ответ."))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let tools = registry(vec![FakeTool::new("edit_file", Risk::Edit, &log).hanging()]);
    let mut h = start(script, tools).await;
    h.input("поправь");
    log.wait_for("start edit_file a.txt").await;
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");

    h.input("дальше");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    assert_eq!(warnings(&events).len(), 1, "{events:?}");
    let sent = h.script.sent();
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[3], ("conv-2".into(), h.user(None, "дальше")));
    h.finish().await;
}

/// The automatic compaction before the message gets the 404: nothing more goes to the old
/// conversation, and the failure of the compaction is not a second notice.
#[tokio::test]
async fn a_compaction_that_finds_the_conversation_gone_leaves_it() {
    let nearly_full = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .packet(&json!({
            "uuid": "a1", "parent_uuid": "u1", "role": "assistant", "type": "chat_assistant",
            "content": {"content": "Привет.", "reasoning_content": null, "tool_calls": null},
            "content_delta": {"content": null, "reasoning_content": null, "tool_calls": null},
            "finished": true,
            "details": {"finish_reason": "stop", "max_context_length": 1000},
            "usage": {"prompt_tokens": 850, "completion_tokens": 0, "total_tokens": 850},
            "diagnostics": null
        }));
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(nearly_full)
        .expect_compact(Err(gone()))
        .expect_create("conv-2")
        .expect_send(SseBuilder::answer("u2", "a2", "Новый ответ."))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.compact = CompactSettings {
        auto: true,
        auto_threshold: Ratio::new(0.80).unwrap(),
    };
    let ask = policy(PermissionMode::Ask);
    let mut h = Harness::start(script, ToolRegistry::new(), ask, config).await;
    h.input("привет");
    h.turn().await;
    h.input("ещё");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    assert_eq!(warnings(&events).len(), 1, "{events:?}");
    // The old size of the context is not shown for the new conversation.
    let percent = |e: &Event| {
        matches!(
            e,
            Event::Status {
                context_percent: Some(_),
                ..
            }
        )
    };
    assert_eq!(count(&events, percent), 0, "{events:?}");
    assert_eq!(conversations(&h), ["conv-1", "conv-2"]);
    h.finish().await;
}

/// A 404 without a conversation of the session is not about one: nothing is started again.
#[tokio::test]
async fn a_404_to_the_creation_is_an_error_as_before() {
    let script = ScriptedBackend::new();
    script.expect_create_err(gone());
    let mut h = start(script, ToolRegistry::new()).await;
    h.input("привет");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::Error { .. })),
        "{events:?}"
    );
    assert_eq!(warnings(&events), Vec::<&str>::new());
    assert_eq!(created(&h), 1);
    h.finish().await;
}

/// The title the user gave belongs to the lost conversation, and `/rewind` offers the message at
/// its place in the new one.
#[tokio::test]
async fn the_journal_and_the_title_follow_the_new_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let meta = SessionMeta::new(ROOT.into(), ROOT.into(), "http://naparnik.test".into());
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Привет."))
        .expect_send_err(gone())
        .expect_create("conv-2")
        .expect_send(SseBuilder::answer("u2", "a2", "Новый ответ."))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.journal = Some(Box::new(JournalWriter::create(tmp.path(), &meta).unwrap()));
    let ask = policy(PermissionMode::Ask);
    let mut h = Harness::start(script, ToolRegistry::new(), ask, config).await;
    h.send(Op::Rename {
        title: "Старое название".into(),
    });
    h.until(|e| matches!(e, Event::Notice { .. })).await;
    h.input("привет");
    h.turn().await;
    h.input("ещё");
    h.turn().await;
    let titles: Vec<Option<String>> = h
        .script
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            BackendCall::CreateConversation { params } => Some(params.title),
            _ => None,
        })
        .collect();
    assert_eq!(titles, [Some("Старое название".to_owned()), None]);
    h.finish().await;

    let files = list_journal_files(tmp.path());
    assert_eq!(files.len(), 1);
    let journal = read_journal(&files[0].path).unwrap();
    let resume = ResumeState::from_journal(&journal).unwrap();
    assert_eq!(resume.conversation_uuid, "conv-2");
    assert_eq!(resume.leaf_uuid.as_deref(), Some("a2"));
    assert_eq!((resume.title, resume.title_by_user), (None, false));
    let places: Vec<String> = points(&journal.records)
        .into_iter()
        .map(|p| p.place.conversation)
        .collect();
    assert_eq!(places, ["conv-1", "conv-2"]);
}
