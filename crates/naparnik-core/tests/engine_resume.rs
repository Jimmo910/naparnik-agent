//! Resume: the engine checks the saved conversation, continues under the saved leaf, closes the
//! saved pending calls first, and makes the preamble due with the resume note.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{Harness, ROOT, budget, config, policy, result, tool_msg};
use naparnik_api::{ApiError, CompactStatus, ErrorKind, ToolStatus};
use naparnik_core::config::{CompactSettings, PermissionMode, Ratio};
use naparnik_core::engine::{Engine, EngineConfig, PreambleSource, ResumeState};
use naparnik_core::protocol::{CallStatus, Event, Op, ToolKind};
use naparnik_core::session::{
    JournalSink, JournalWriter, PendingCall, SessionMeta, SessionState, read_journal,
};
use naparnik_core::tool::{LineEnding, ReadRecord, TextEncoding, ToolRegistry};
use naparnik_testkit::{BackendCall, ScriptedBackend, SseBuilder};

const ENV: &str = "<naparnik_env>env</naparnik_env>";
const NOTE: &str = "The session was resumed: read files again before you edit them.";
/// The model gets the English comment, the screen the Russian one.
const CLOSED: &str = "The call was not run: the user sent a new message";
const CLOSED_SCREEN: &str = "Вызов не выполнен: пользователь отправил новое сообщение";

fn resume(conversation: &str, leaf: &str, pending: &[(&str, &str)]) -> ResumeState {
    ResumeState::from_state(&SessionState {
        conversation_uuid: Some(conversation.to_owned()),
        leaf_uuid: Some(leaf.to_owned()),
        unconfirmed_calls: Vec::new(),
        pending_calls: pending
            .iter()
            .map(|(id, name)| PendingCall {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
            })
            .collect(),
        preamble_due: false,
        mode: PermissionMode::Ask,
        title: None,
        extra_dirs: Vec::new(),
    })
    .unwrap()
}

fn resumed_config(state: ResumeState) -> EngineConfig {
    let mut config = config();
    config.preamble = PreambleSource::Text(ENV.to_owned());
    config.resume = Some(state);
    config
}

/// Starts the engine and returns the start events up to `SessionStarted` and what follows it
/// right away (`ResumeFailed` or a warning), if anything.
async fn start(script: ScriptedBackend, config: EngineConfig) -> (Harness, Event) {
    let tools = ToolRegistry::new();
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
    let first = h.next().await;
    (h, first)
}

fn answer_under(parent: &str, user: &str, assistant: &str) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, Some(parent))
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "Продолжаю.", &[], "stop", None)
}

#[test]
fn resume_state_needs_a_conversation() {
    let state = SessionState {
        conversation_uuid: None,
        leaf_uuid: None,
        unconfirmed_calls: Vec::new(),
        pending_calls: vec![],
        preamble_due: true,
        mode: PermissionMode::Ask,
        title: None,
        extra_dirs: Vec::new(),
    };
    assert_eq!(ResumeState::from_state(&state), None);
}

#[tokio::test]
async fn resume_sends_the_next_message_under_the_saved_leaf_with_the_note() {
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(answer_under("a7", "u8", "a8"))
        .always_budget(Ok(budget()));
    let mut config = resumed_config(resume("conv-1", "a7", &[]));
    let tracker = Arc::clone(&config.read_tracker);
    let file = Path::new(ROOT).join("a.txt");
    tracker.record(
        &file,
        ReadRecord {
            mtime: None,
            len: 1,
            sha256: ReadRecord::digest(b"x"),
            encoding: TextEncoding::Utf8,
            bom: false,
            line_ending: LineEnding::Lf,
        },
    );
    config.session_id = "s1".into();
    let (mut h, first) = start(script, config).await;
    assert_eq!(
        first,
        Event::SessionStarted {
            session_id: "s1".into(),
            conversation_uuid: Some("conv-1".into()),
            cwd: PathBuf::from(ROOT),
        }
    );
    assert_eq!(tracker.get(&file), None, "the read tracker is emptied");

    h.input("дальше");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { last_message_uuid: Some(l), .. }) if l == "a8"),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ConversationStarted { .. }))
    );
    assert_eq!(
        h.sent(),
        [h.user(Some("a7"), &format!("{ENV}\n{NOTE}\n\nдальше"))]
    );
    assert_eq!(
        h.script.calls()[0],
        BackendCall::GetConversation {
            conversation: "conv-1".into()
        }
    );
    h.finish().await;
}

#[tokio::test]
async fn a_resumed_chat_reports_an_unavailable_mcp_tool() {
    let name = "mcp__demo__lookup";
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(
            SseBuilder::new()
                .user_echo("u8", Some("a7"))
                .assistant_start("a8", "u8")
                .assistant_final("a8", "u8", "", &[("c1", name, "{}")], "tool_calls", None),
        )
        .expect_send(SseBuilder::new().assistant_final("a9", "a8", "Done", &[], "stop", None))
        .always_budget(Ok(budget()));
    let (mut h, _) = start(script, resumed_config(resume("conv-1", "a7", &[]))).await;
    h.input("дальше");
    let events = h
        .until(|e| matches!(e, Event::ToolCallStarted { .. }))
        .await;
    assert!(events.iter().any(|e| matches!(e, Event::ToolCallStarted {
        name: tool, kind: ToolKind::Client, ..
    } if tool == name)));
    h.turn().await;
    let gone = "This tool is no longer available. Do not retry it until it is listed again.";
    let expected = result("c1", ToolStatus::Error, Some(gone));
    assert_eq!(h.sent()[1], tool_msg("a8", vec![expected]));
    h.finish().await;
}

#[tokio::test]
async fn resume_closes_the_saved_pending_calls_before_the_first_input() {
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a7", "c1", "edit_file", "rejected", None)
                .tool_message("t2", "t1", "c2", "srv", "rejected", None),
        )
        .expect_send(answer_under("t2", "u8", "a8"))
        .always_budget(Ok(budget()));
    let config = resumed_config(resume(
        "conv-1",
        "a7",
        &[("c1", "edit_file"), ("c2", "srv")],
    ));
    let (mut h, first) = start(script, config).await;
    assert!(matches!(
        first,
        Event::SessionStarted {
            conversation_uuid: Some(_),
            ..
        }
    ));

    h.input("дальше");
    let events = h.turn().await;
    for id in ["c1", "c2"] {
        assert!(
            events.contains(&Event::ToolCallFinished {
                call_id: id.into(),
                status: CallStatus::Rejected,
                output_preview: CLOSED_SCREEN.into(),
                missing: false,
            }),
            "{events:?}"
        );
    }
    let sent = h.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0],
        tool_msg(
            "a7",
            vec![
                result("c1", ToolStatus::Rejected, Some(CLOSED)),
                result("c2", ToolStatus::Rejected, Some(CLOSED)),
            ]
        )
        .without_generation()
    );
    assert_eq!(
        sent[1],
        h.user(Some("t2"), &format!("{ENV}\n{NOTE}\n\nдальше"))
    );
    h.finish().await;
}

#[tokio::test]
async fn a_deleted_conversation_is_a_typed_resume_failure_and_a_new_one_starts() {
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Err(ApiError::Http {
            status: 404,
            error_type: Some("resource_not_found".into()),
            message: "Conversation not found".into(),
            retry_after: None,
        }))
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Привет."))
        .always_budget(Ok(budget()));
    let config = resumed_config(resume("conv-old", "a7", &[("c1", "edit_file")]));
    let (mut h, first) = start(script, config).await;
    assert!(
        matches!(
            first,
            Event::SessionStarted {
                conversation_uuid: None,
                ..
            }
        ),
        "{first:?}"
    );
    assert_eq!(
        h.next().await,
        Event::ResumeFailed {
            conversation_uuid: "conv-old".into(),
            kind: ErrorKind::NotFound,
            message: "диалог удалён на сервере; следующее сообщение начнёт новый диалог \
                      (журнал сеанса сохранён)"
                .into(),
        }
    );

    // The engine stays usable: a new conversation, no saved leaf, no closing, no resume note.
    h.input("привет");
    let events = h.turn().await;
    assert!(events.contains(&Event::ConversationStarted {
        conversation_uuid: "conv-1".into()
    }));
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(h.sent(), [h.user(None, &format!("{ENV}\n\nпривет"))]);
    h.finish().await;
}

async fn refused_resume(path: &Path) -> Harness {
    let script = ScriptedBackend::new();
    script.expect_get_conversation(Err(ApiError::Http {
        status: 403,
        error_type: Some("access_denied".into()),
        message: "Unavailable".into(),
        retry_after: None,
    }));
    let journal = read_journal(path).unwrap();
    let mut config = resumed_config(ResumeState::from_journal(&journal).unwrap());
    config.journal = Some(Box::new(JournalWriter::append(path).unwrap()));
    let (mut h, _) = start(script, config).await;
    assert!(matches!(h.next().await, Event::ResumeFailed { .. }));
    h
}

#[tokio::test]
async fn failed_creation_after_a_refused_resume_keeps_the_old_position() {
    let tmp = tempfile::tempdir().unwrap();
    let path = journal_with(tmp.path(), &[]);
    let saved = read_journal(&path).unwrap().last_state.unwrap();
    let mut h = refused_resume(&path).await;
    h.script
        .expect_create_err(ApiError::Network {
            message: "offline".into(),
        })
        .always_budget(Ok(budget()));
    h.input("привет");
    assert!(matches!(h.turn().await.last(), Some(Event::Error { .. })));
    h.finish().await;
    assert_eq!(read_journal(&path).unwrap().last_state, Some(saved));
}

#[tokio::test]
async fn refused_resume_saves_a_rename_and_added_directory_without_a_message() {
    let tmp = tempfile::tempdir().unwrap();
    let path = journal_with(tmp.path(), &[]);
    let mut saved = read_journal(&path).unwrap().last_state.unwrap();
    saved.title = Some("Original".into());
    saved.extra_dirs.push(tmp.path().join("previous"));
    JournalWriter::append(&path).unwrap().state(&saved).unwrap();

    let mut h = refused_resume(&path).await;
    h.send(Op::Rename {
        title: "Edited".into(),
    });
    assert!(matches!(h.next().await, Event::Notice { .. }));
    let added = tempfile::tempdir().unwrap();
    let dir = added.path().canonicalize().unwrap();
    h.send(Op::AddDir { path: dir.clone() });
    assert!(matches!(h.next().await, Event::Notice { .. }));
    h.finish().await;

    saved.title = Some("Edited".into());
    saved.extra_dirs.push(dir);
    assert_eq!(read_journal(&path).unwrap().last_state, Some(saved));
}

#[tokio::test]
async fn failed_resume_keeps_the_journal_position_until_a_new_conversation_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let path = journal_with(tmp.path(), &[]);
    let mut saved = read_journal(&path).unwrap().last_state.unwrap();
    saved.title = Some("Saved".into());
    saved.extra_dirs.push(tmp.path().to_owned());
    saved.pending_calls.push(PendingCall {
        id: "c1".into(),
        name: "edit_file".into(),
    });
    JournalWriter::append(&path).unwrap().state(&saved).unwrap();

    for send in [false, true] {
        let mut h = refused_resume(&path).await;
        if send {
            h.script
                .expect_create("conv-new")
                .expect_send(SseBuilder::answer("u1", "a1", "Ответ"))
                .always_budget(Ok(budget()));
            h.input("привет");
            h.turn().await;
        }
        h.finish().await;
        let last = read_journal(&path).unwrap().last_state.unwrap();
        if send {
            assert_eq!(last.conversation_uuid.as_deref(), Some("conv-new"));
            assert_eq!(last.leaf_uuid.as_deref(), Some("a1"));
            assert!(last.pending_calls.is_empty());
        } else {
            assert_eq!(last, saved);
        }
    }
}

#[tokio::test]
async fn an_unreachable_server_keeps_the_resumed_conversation_with_a_warning() {
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Err(ApiError::Network {
            message: "refused".into(),
        }))
        .expect_send(answer_under("a7", "u8", "a8"))
        .always_budget(Ok(budget()));
    let (mut h, first) = start(script, resumed_config(resume("conv-1", "a7", &[]))).await;
    assert!(matches!(
        first,
        Event::SessionStarted {
            conversation_uuid: Some(_),
            ..
        }
    ));
    assert!(matches!(h.next().await, Event::Warning { message } if message.contains("refused")));
    h.input("дальше");
    h.turn().await;
    assert_eq!(
        h.sent(),
        [h.user(Some("a7"), &format!("{ENV}\n{NOTE}\n\nдальше"))]
    );
    h.finish().await;
}

#[tokio::test]
async fn restored_calls_survive_a_conflict_and_close_on_validation_failure() {
    let script = ScriptedBackend::new();
    let busy = || ApiError::Http {
        status: 409,
        error_type: Some("conflict".into()),
        message: "busy".into(),
        retry_after: None,
    };
    script
        .expect_get_conversation(Ok(()))
        .expect_send_err(busy())
        .expect_send_err(busy())
        .expect_send_err(ApiError::Http {
            status: 422,
            error_type: Some("validation".into()),
            message: "tool_call_id: no such pending call".into(),
            retry_after: None,
        })
        .expect_send(answer_under("a7", "u8", "a8"))
        .always_budget(Ok(budget()));
    let config = resumed_config(resume("conv-1", "a7", &[("c1", "edit_file")]));
    let (mut h, _) = start(script, config).await;

    h.input("первый вопрос");
    let events = h.turn().await;
    assert!(matches!(
        events.last(),
        Some(Event::Error {
            kind: ErrorKind::Conflict,
            ..
        })
    ));
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("в терминале /new") && message.contains("/rewind")
            && !message.contains("сохранил результаты"))));
    let closing =
        tool_msg("a7", vec![result("c1", ToolStatus::Rejected, Some(CLOSED))]).without_generation();
    assert_eq!(h.sent(), [closing.clone(), closing.clone()]);

    h.input("дальше");
    let events = h.turn().await;
    let warnings: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            Event::Warning { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(warnings.len(), 1, "{events:?}");
    assert!(warnings[0].contains("уже закрыты"), "{warnings:?}");
    assert!(warnings[0].contains("no such pending call"), "{warnings:?}");
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { last_message_uuid: Some(l), .. }) if l == "a8"),
        "{events:?}"
    );
    let sent = h.sent();
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[2], closing);
    assert_eq!(
        sent[3],
        h.user(Some("a7"), &format!("{ENV}\n{NOTE}\n\nдальше"))
    );

    // Dropped for good: the next input closes nothing.
    h.script.expect_send(answer_under("a8", "u9", "a9"));
    h.input("ещё");
    h.turn().await;
    assert_eq!(h.sent()[4], h.user(Some("a8"), "ещё"));
    h.finish().await;
}

#[tokio::test]
async fn a_4xx_to_closing_calls_of_this_process_does_not_block_the_question() {
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(
            SseBuilder::new()
                .user_echo("u8", Some("a7"))
                .assistant_start("a8", "u8")
                .assistant_final("a8", "u8", "", &[("c9", "srv", "{}")], "tool_calls", None),
        )
        .expect_send_err(ApiError::Http {
            status: 422,
            error_type: Some("validation".into()),
            message: "bad".into(),
            retry_after: None,
        })
        .expect_send_err(ApiError::Http {
            status: 422,
            error_type: Some("validation".into()),
            message: "bad".into(),
            retry_after: None,
        })
        .expect_send(answer_under("a8", "u9", "a9"))
        .always_budget(Ok(budget()));
    let (mut h, _) = start(script, resumed_config(resume("conv-1", "a7", &[]))).await;
    h.input("дальше");
    h.until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");
    h.input("снова");
    let events = h.turn().await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Warning { message } if message.contains("bad")))
    );
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(h.sent()[3], h.user(Some("a8"), "снова"));
    h.finish().await;
}

fn usage(context_tokens: u64) -> Event {
    Event::Usage {
        prompt_tokens: context_tokens,
        cached_tokens: 0,
        completion_tokens: 0,
        context_tokens,
        max_context: 1000,
    }
}

/// A journal of conversation `conv-1` with these events, its leaf `a7`; returns the path.
fn journal_with(dir: &Path, events: &[Event]) -> PathBuf {
    let meta = SessionMeta::new(ROOT.into(), ROOT.into(), "http://naparnik.test".into());
    let mut w = JournalWriter::create(dir, &meta).unwrap();
    w.event(&Event::ConversationStarted {
        conversation_uuid: "conv-1".into(),
    })
    .unwrap();
    for event in events {
        w.event(event).unwrap();
    }
    w.state(&SessionState {
        conversation_uuid: Some("conv-1".into()),
        leaf_uuid: Some("a7".into()),
        unconfirmed_calls: Vec::new(),
        pending_calls: vec![],
        preamble_due: false,
        mode: PermissionMode::Ask,
        title: None,
        extra_dirs: Vec::new(),
    })
    .unwrap();
    w.path().unwrap().to_path_buf()
}

fn last_usage(events: &[Event]) -> Option<(u64, u64)> {
    let tmp = tempfile::tempdir().unwrap();
    let journal = read_journal(&journal_with(tmp.path(), events)).unwrap();
    ResumeState::from_journal(&journal).unwrap().last_usage
}

#[test]
fn from_journal_takes_the_last_usage_of_the_conversation() {
    let compacted = Event::Compacted {
        status: "compact_finished".into(),
    };
    assert_eq!(last_usage(&[]), None);
    assert_eq!(last_usage(&[usage(300), usage(850)]), Some((850, 1000)));
    // A compaction makes the old size meaningless until the next usage.
    assert_eq!(last_usage(&[usage(850), compacted.clone()]), None);
    assert_eq!(
        last_usage(&[usage(850), compacted, usage(400)]),
        Some((400, 1000))
    );
    // The usage of an earlier conversation does not count.
    assert_eq!(
        last_usage(&[
            usage(850),
            Event::ConversationStarted {
                conversation_uuid: "conv-1".into()
            }
        ]),
        None
    );
}

#[tokio::test]
async fn the_first_input_after_resume_compacts_when_the_saved_usage_is_over_the_threshold() {
    let tmp = tempfile::tempdir().unwrap();
    let path = journal_with(tmp.path(), &[usage(850)]);
    let resume = ResumeState::from_journal(&read_journal(&path).unwrap()).unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_compact(Ok(CompactStatus::Finished))
        .expect_send(answer_under("a7", "u8", "a8"))
        .always_budget(Ok(budget()));
    let mut config = resumed_config(resume);
    config.compact = CompactSettings {
        auto: true,
        auto_threshold: Ratio::new(0.80).unwrap(),
    };
    let (mut h, _) = start(script, config).await;

    h.input("дальше");
    let events = h.turn().await;
    assert!(
        events.contains(&Event::Compacted {
            status: "compact_finished".into()
        }),
        "{events:?}"
    );
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(
        h.script.calls()[1],
        BackendCall::Compact {
            conversation: "conv-1".into(),
            instruction: String::new(),
        }
    );
    h.finish().await;
}
