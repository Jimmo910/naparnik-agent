//! What the service reports about a message (`diagnostics` of a packet): a line of the journal, and
//! one warning per turn when the message was attached elsewhere or calls were ignored.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;

use common::{FakeTool, Harness, Log, ROOT, budget, config, policy, registry};
use naparnik_api::Diagnostics;
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::session::{
    JournalRecord, JournalWriter, SessionMeta, list_journal_files, read_journal,
};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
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
