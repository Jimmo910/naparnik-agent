//! What the service reports about a message (`diagnostics` of a packet): a line of the journal, and
//! one warning per turn when the message was attached elsewhere or calls were ignored.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::time::Duration;

use common::{FakeTool, Harness, Log, ROOT, budget, config, policy, registry};
use naparnik_api::{ApiError, ConversationMessage, Diagnostics};
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::{Engine, ResumeState};
use naparnik_core::protocol::{Event, Op, Risk};
use naparnik_core::rewind::{Place, Request};
use naparnik_core::session::{
    JournalRecord, JournalWriter, SessionMeta, list_journal_files, read_journal,
};
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};
use serde_json::{Value, json};

const CALL: (&str, &str, &str) = ("c1", "read_file", r#"{"path":"a.txt"}"#);

/// An engine with the tool `read_file` that writes its journal under `data`.
async fn start(script: ScriptedBackend, data: &Path) -> Harness {
    script.always_budget(Ok(budget()));
    let meta = SessionMeta::new(ROOT.into(), ROOT.into(), "http://naparnik.test".into());
    let mut config = config();
    config.journal = Some(Box::new(JournalWriter::create(data, &meta).unwrap()));
    let tool = FakeTool::new("read_file", Risk::ReadOnly, &Log::default());
    let ask = policy(PermissionMode::Ask);
    Harness::start(script, registry(vec![tool]), ask, config).await
}

/// The echo of the user message `user` with these `diagnostics`, and the answer `assistant`.
fn answer(parent: Option<&str>, diagnostics: Value, user: &str, assistant: &str) -> SseBuilder {
    SseBuilder::new()
        .diagnostics(diagnostics)
        .user_echo(user, parent)
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "Готово.", &[], "stop", None)
}

/// The answer to a user message: the model calls `read_file`.
fn call_stream() -> SseBuilder {
    SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &[CALL], "tool_calls", None)
}

/// The echo of the result of [`CALL`] with these `diagnostics`, and the answer.
fn after_result(diagnostics: Value) -> SseBuilder {
    SseBuilder::new()
        .diagnostics(diagnostics)
        .tool_message("t1", "a1", "c1", "read_file", "ok", Some("r"))
        .assistant_start("a2", "t1")
        .assistant_final("a2", "t1", "Готово.", &[], "stop", None)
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

fn completed(events: &[Event]) -> bool {
    matches!(events.last(), Some(Event::TurnCompleted { .. }))
}

/// The diagnostics in the only journal under `data`.
fn journaled(data: &Path) -> Vec<Diagnostics> {
    let files = list_journal_files(data);
    assert_eq!(files.len(), 1);
    let journal = read_journal(&files[0].path).unwrap();
    assert!(journal.warnings.is_empty(), "{:?}", journal.warnings);
    journal
        .records
        .into_iter()
        .filter_map(|r| match r {
            JournalRecord::Diagnostics { report, .. } => Some(report),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_moved_message_is_one_warning_and_a_journal_record() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    let moved = json!({"reanchored": true, "anchor": "a0", "branch_tail": "a9"});
    script
        .expect_create("conv-1")
        .expect_send(answer(None, moved, "u1", "a1"))
        .expect_send(answer(Some("a1"), json!(null), "u2", "a2"));
    let mut h = start(script, tmp.path()).await;
    h.input("привет");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    let shown = warnings(&events);
    assert_eq!(shown.len(), 1, "{events:?}");
    assert!(shown[0].contains("не к тому месту диалога"), "{shown:?}");

    // The next message goes under the leaf, not under what the service named.
    h.input("дальше");
    assert_eq!(warnings(&h.turn().await), Vec::<&str>::new());
    assert_eq!(h.sent()[1].parent_uuid.as_deref(), Some("a1"));
    h.finish().await;
    let expected = Diagnostics {
        reanchored: true,
        anchor: Some("a0".into()),
        branch_tail: Some("a9".into()),
        ..Diagnostics::default()
    };
    assert_eq!(journaled(tmp.path()), [expected]);
}

/// An answer that begins and goes on for ever.
fn endless(parent: Option<&str>, user: &str, assistant: &str) -> ScriptedStream {
    let begin = SseBuilder::new()
        .user_echo(user, parent)
        .assistant_start(assistant, user)
        .text(assistant, "Нача");
    ScriptedStream::sse(begin).hang()
}

/// The message sent under `anchor` went behind `tail`.
fn moved(anchor: &str, tail: &str) -> Value {
    json!({"reanchored": true, "anchor": anchor, "branch_tail": tail})
}

fn saved(uuid: &str, parent: Option<&str>, role: &str) -> ConversationMessage {
    ConversationMessage {
        uuid: uuid.to_owned(),
        parent_uuid: parent.map(str::to_owned),
        role: role.to_owned(),
        content: Value::Null,
        create_time: None,
    }
}

async fn stop_the_answer(h: &mut Harness) {
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    h.send(Op::Interrupt);
    assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
}

#[tokio::test]
async fn a_message_behind_a_stopped_answer_is_no_warning_but_a_later_move_is() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(endless(None, "u1", "a1"))
        .expect_send(answer(Some("a1"), moved("u1", "a1"), "u2", "a2"))
        .expect_send(answer(Some("a1"), moved("a2", "a1"), "u3", "a3"));
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    stop_the_answer(&mut h).await;

    h.input("два");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    assert_eq!(warnings(&events), Vec::<&str>::new());

    // The conversation goes on from the new place, and nothing was stopped there.
    h.input("три");
    assert_eq!(warnings(&h.turn().await).len(), 1);
    let parents: Vec<_> = h.sent().into_iter().map(|m| m.parent_uuid).collect();
    assert_eq!(parents, [None, Some("u1".into()), Some("a2".into())]);
    h.finish().await;
    assert_eq!(journaled(tmp.path()).len(), 2);
}

#[tokio::test]
async fn after_a_stopped_answer_another_place_is_still_a_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(endless(None, "u1", "a1"))
        .expect_send(answer(Some("a1"), moved("a0", "a1"), "u2", "a2"));
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    stop_the_answer(&mut h).await;
    h.input("два");
    assert_eq!(warnings(&h.turn().await).len(), 1);
    h.finish().await;
}

/// A tail that is not the announced answer: the saved conversation tells whose it is.
#[tokio::test]
async fn an_unknown_tail_after_a_stopped_answer_is_looked_up_once() {
    let question = || saved("u1", None, "user");
    let other = || saved("x0", Some("u1"), "user");
    let cases = [
        // The service saved the stopped answer under another uuid.
        (
            Ok(vec![question(), saved("x1", Some("u1"), "assistant")]),
            0,
        ),
        // Somebody else wrote there: another client or a fork.
        (
            Ok(vec![
                question(),
                other(),
                saved("x1", Some("x0"), "assistant"),
            ]),
            1,
        ),
        (Ok(vec![question(), saved("x1", Some("u1"), "user")]), 1),
        (Ok(vec![question()]), 1),
        (
            Err(ApiError::Network {
                message: "сбой".into(),
            }),
            1,
        ),
    ];
    for (list, expected) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(endless(None, "u1", "a1"))
            .expect_send(answer(Some("x1"), moved("u1", "x1"), "u2", "a2"));
        match list {
            Ok(list) => script.expect_saved(list),
            Err(error) => script.expect_get_conversation(Err(error)),
        };
        let mut h = start(script, tmp.path()).await;
        h.input("раз");
        stop_the_answer(&mut h).await;
        h.input("два");
        let events = h.turn().await;
        assert!(completed(&events), "{events:?}");
        assert_eq!(warnings(&events).len(), expected, "{events:?}");
        h.finish().await;
    }
}

/// `/btw` stands under the same message, and the conversation does not know it.
#[tokio::test]
async fn a_message_behind_a_side_question_is_a_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(endless(None, "u1", "a1"))
        .expect_send(answer(Some("u1"), json!(null), "b1", "b2"))
        .expect_send(answer(Some("b2"), moved("u1", "b2"), "u2", "a2"))
        .expect_saved(vec![
            saved("u1", None, "user"),
            saved("b1", Some("u1"), "user"),
            saved("b2", Some("b1"), "assistant"),
        ]);
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    stop_the_answer(&mut h).await;
    let text = "кстати".to_owned();
    h.send(Op::Btw { text });
    assert!(completed(&h.turn().await));
    h.input("два");
    assert_eq!(warnings(&h.turn().await).len(), 1);
    h.finish().await;
}

/// Back to before the second message, under `a1`.
fn back_to_the_first_answer() -> Op {
    Op::Rewind(Box::new(Request {
        message: 1,
        to: Some(Place {
            conversation: "conv-1".into(),
            parent: Some("a1".into()),
            preamble: false,
        }),
        files: Vec::new(),
    }))
}

/// The second message was stopped before its echo: its place is the one the rewind goes to.
#[tokio::test]
async fn a_rewind_forgets_the_stopped_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(answer(None, json!(null), "u1", "a1"))
        .expect_send(ScriptedStream::new(Vec::<u8>::new()).hang())
        .expect_send(answer(Some("x1"), moved("a1", "x1"), "u3", "a3"));
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    h.turn().await;
    h.input("два");
    h.until(|e| matches!(e, Event::UserMessage { .. })).await;
    while h.sent().len() < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    h.send(Op::Interrupt);
    h.turn().await;
    h.send(back_to_the_first_answer());
    h.input("три");
    assert_eq!(warnings(&h.turn().await).len(), 1);
    h.finish().await;
}

/// Two messages, the answer `a2` to the second one stopped, then `then`; the state a resume finds.
async fn left_after_a_stop(then: Option<Op>) -> ResumeState {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(answer(None, json!(null), "u1", "a1"))
        .expect_send(endless(Some("a1"), "u2", "a2"));
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    h.turn().await;
    h.input("два");
    stop_the_answer(&mut h).await;
    if let Some(op) = then {
        h.send(op);
        h.until(|e| matches!(e, Event::Notice { .. })).await;
    }
    h.finish().await;
    let journal = read_journal(&list_journal_files(tmp.path())[0].path).unwrap();
    ResumeState::from_journal(&journal).unwrap()
}

/// The events of the first message after a resume; the service moves it behind `a2`.
async fn first_after_resume(state: ResumeState) -> Vec<Event> {
    let leaf = state.leaf_uuid.clone().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(answer(Some("a2"), moved(&leaf, "a2"), "u3", "a3"))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.resume = Some(state);
    let ask = policy(PermissionMode::Ask);
    let mut engine = Engine::spawn(script.shared(), registry(Vec::new()), ask, config);
    let text = "три".to_owned();
    engine.ops.send(Op::UserInput { text }).unwrap();
    let mut events = Vec::new();
    while !completed(&events) {
        let wait = Duration::from_secs(10);
        let event = tokio::time::timeout(wait, engine.events.recv()).await;
        events.push(event.unwrap().unwrap());
    }
    script.verify();
    events
}

/// After the rewind the message goes under `a1`: behind `a2` is a branch the user has left.
#[tokio::test]
async fn a_resume_after_a_stop_and_a_rewind_still_warns() {
    let state = left_after_a_stop(Some(back_to_the_first_answer())).await;
    assert_eq!(state.leaf_uuid.as_deref(), Some("a1"));
    let events = first_after_resume(state).await;
    assert_eq!(warnings(&events).len(), 1, "{events:?}");
}

/// The program was closed after the stop: the resumed session knows of it from the journal.
#[tokio::test]
async fn a_resumed_session_remembers_the_stopped_answer() {
    let state = left_after_a_stop(None).await;
    assert_eq!(state.leaf_uuid.as_deref(), Some("u2"));
    let events = first_after_resume(state).await;
    assert_eq!(warnings(&events), Vec::<&str>::new());
}

#[tokio::test]
async fn each_kind_warns_once_per_turn_and_again_in_the_next_one() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    let both = json!({"reanchored": true, "ignored_tool_call_ids": ["c7", "c8"]});
    let twice = SseBuilder::new()
        .diagnostics(both.clone())
        .user_echo("u1", None)
        .diagnostics(both.clone())
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "Готово.", &[], "stop", None);
    script
        .expect_create("conv-1")
        .expect_send(twice)
        .expect_send(answer(Some("a1"), both, "u2", "a2"));
    let mut h = start(script, tmp.path()).await;
    for input in ["привет", "дальше"] {
        h.input(input);
        let events = h.turn().await;
        assert!(completed(&events), "{events:?}");
        let shown = warnings(&events);
        assert_eq!(shown.len(), 2, "{events:?}");
        // The program does not know these calls: only their number.
        assert!(shown[1].ends_with("вызовы инструментов (2)"), "{shown:?}");
    }
    h.finish().await;
    assert_eq!(journaled(tmp.path()).len(), 3);
}

#[tokio::test]
async fn an_ignored_call_is_named_by_its_tool() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call_stream())
        .expect_send(after_result(json!({"ignored_tool_call_ids": ["c1"]})));
    let mut h = start(script, tmp.path()).await;
    h.input("прочитай");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    let shown = warnings(&events);
    assert_eq!(shown.len(), 1, "{events:?}");
    assert!(shown[0].contains("проигнорировал"), "{}", shown[0]);
    assert!(shown[0].ends_with("(1): read_file"), "{}", shown[0]);
    h.finish().await;
    let expected = Diagnostics {
        ignored_tool_call_ids: vec!["c1".into()],
        ..Diagnostics::default()
    };
    assert_eq!(journaled(tmp.path()), [expected]);
}

#[tokio::test]
async fn replay_and_a_closed_task_go_only_to_the_journal() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    let closed = json!({"task_closed": true});
    script
        .expect_create("conv-1")
        .expect_send(answer(None, json!({"replay": true}), "u1", "a1"))
        .expect_send(answer(Some("a1"), closed, "u2", "a2"));
    let mut h = start(script, tmp.path()).await;
    for input in ["привет", "дальше"] {
        h.input(input);
        let events = h.turn().await;
        assert!(completed(&events), "{events:?}");
        assert_eq!(warnings(&events), Vec::<&str>::new());
    }
    h.finish().await;
    let replay = Diagnostics {
        replay: true,
        ..Diagnostics::default()
    };
    let task_closed = Diagnostics {
        task_closed: true,
        ..Diagnostics::default()
    };
    assert_eq!(journaled(tmp.path()), [replay, task_closed]);
}

#[tokio::test]
async fn a_quiet_or_broken_value_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    let quiet = json!({
        "reanchored": false, "anchor": "a0", "branch_tail": "a0", "replay": false,
        "ignored_tool_call_ids": [], "task_closed": false
    });
    let broken = json!({"reanchored": "yes", "ignored_tool_call_ids": 5});
    script
        .expect_create("conv-1")
        .expect_send(answer(None, quiet, "u1", "a1"))
        .expect_send(answer(Some("a1"), broken, "u2", "a2"))
        .expect_send(answer(Some("a2"), json!("text"), "u3", "a3"));
    let mut h = start(script, tmp.path()).await;
    for input in ["раз", "два", "три"] {
        h.input(input);
        let events = h.turn().await;
        assert!(completed(&events), "{events:?}");
        assert_eq!(warnings(&events), Vec::<&str>::new());
    }
    h.finish().await;
    assert_eq!(journaled(tmp.path()), Vec::<Diagnostics>::new());
}
