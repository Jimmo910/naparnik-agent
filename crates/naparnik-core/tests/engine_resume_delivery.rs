//! Restart from the journal at different points in the delivery of tool results.

#![cfg(test)]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{FakeTool, Harness, Log, ROOT, budget, config, policy, registry};
use naparnik_api::{ApiError, OutgoingContent, OutgoingMessage, ToolContent, ToolStatus};
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::{Engine, ResumeState};
use naparnik_core::protocol::{Event, Op, Risk};
use naparnik_core::rewind::{Place, Request};
use naparnik_core::session::{JournalWriter, SessionMeta, read_journal};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

fn refused(status: u16) -> ApiError {
    ApiError::Http {
        status,
        error_type: None,
        message: "refused".into(),
    }
}

fn answer(parent: &str) -> SseBuilder {
    SseBuilder::new()
        .user_echo("u2", Some(parent))
        .assistant_start("a2", "u2")
        .assistant_final("a2", "u2", "Done", &[], "stop", None)
}

fn question(message: &OutgoingMessage) -> &str {
    let OutgoingContent::Text(text) = &message.content else {
        panic!("expected a question")
    };
    text
}

async fn start(dir: &Path, script: ScriptedBackend) -> (Harness, PathBuf) {
    start_in_mode(dir, script, PermissionMode::AutoEdit).await
}

async fn start_in_mode(
    dir: &Path,
    script: ScriptedBackend,
    mode: PermissionMode,
) -> (Harness, PathBuf) {
    let tools = registry(vec![FakeTool::new(
        "edit_file",
        Risk::Edit,
        &Log::default(),
    )]);
    start_with_tools(dir, script, mode, tools).await
}

async fn start_with_tools(
    dir: &Path,
    script: ScriptedBackend,
    mode: PermissionMode,
    tools: ToolRegistry,
) -> (Harness, PathBuf) {
    let meta = SessionMeta::new(ROOT.into(), ROOT.into(), "https://example.invalid".into());
    let writer = JournalWriter::create(dir, &meta).unwrap();
    let path = writer.path().unwrap().to_owned();
    let mut config = config();
    config.journal = Some(Box::new(writer));
    let h = Harness::start(script, tools, policy(mode), config).await;
    h.input("edit");
    (h, path)
}

fn edit() -> ScriptedBackend {
    with_calls(&[("c1", "edit_file", r#"{"path":"a.txt"}"#)])
}

fn with_calls(calls: &[(&str, &str, &str)]) -> ScriptedBackend {
    let script = ScriptedBackend::new();
    script.expect_create("conv-1").expect_send(
        SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .assistant_final("a1", "u1", "", calls, "tool_calls", None),
    );
    script
}

fn snapshot(path: &Path) -> ResumeState {
    let journal = read_journal(path).unwrap();
    assert!(journal.warnings.is_empty());
    ResumeState::from_journal(&journal).unwrap()
}

async fn resume(state: ResumeState, script: ScriptedBackend, path: Option<&Path>) -> Harness {
    let mut config = config();
    config.resume = Some(state);
    if let Some(path) = path {
        config.journal = Some(Box::new(JournalWriter::append(path).unwrap()));
    }
    let tools = ToolRegistry::new();
    script.always_budget(Ok(budget()));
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
    h.input("continue");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    h
}

async fn wait_for_headers(h: &Harness) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.script.open_streams() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn next_question(state: ResumeState, parent: &str, path: Option<&Path>) -> String {
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(answer(parent));
    let h = resume(state, script, path).await;
    let sent = h.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].parent_uuid.as_deref(), Some(parent));
    h.finish().await;
    question(&sent[0]).to_owned()
}

#[tokio::test]
async fn a_partial_echo_leaves_only_the_other_result_in_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let script = with_calls(&[
        ("c1", "edit_file", r#"{"path":"a.txt"}"#),
        ("c2", "edit_file", r#"{"path":"b.txt"}"#),
    ]);
    script.expect_send(
        ScriptedStream::sse(SseBuilder::new().tool_message(
            "t1",
            "a1",
            "c1",
            "edit_file",
            "ok",
            None,
        ))
        .hang(),
    );
    let (mut h, path) = start(dir.path(), script).await;
    h.until(|e| matches!(e, Event::ToolCallFinished { call_id, .. } if call_id == "c2"))
        .await;
    wait_for_headers(&h).await;
    let state = snapshot(&path);
    assert_eq!(state.leaf_uuid.as_deref(), Some("t1"));
    h.finish().await;
    let text = next_question(state, "t1", None).await;
    assert!(text.contains("edit_file \"b.txt\" (c2)") && !text.contains("c1"));
}

#[tokio::test]
async fn a_refused_closing_of_a_started_call_keeps_execution_uncertain() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, path) = start_in_mode(dir.path(), edit(), PermissionMode::Ask).await;
    h.until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    let state = snapshot(&path);
    h.script.expect_send_err(refused(500));
    h.finish().await;
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send_err(refused(422))
        .expect_send(answer("a1"));
    let h = resume(state, script, None).await;
    let sent = h.sent();
    let text = question(&sent[1]);
    assert!(text.contains("unknown whether") && text.contains("edit_file \"a.txt\" (c1)"));
    assert!(!text.contains("These calls ran"));
    h.finish().await;
}

async fn stopped_commands(calls: &[(&str, &str, &str)], quit: bool) -> Vec<ToolContent> {
    let dir = tempfile::tempdir().unwrap();
    let script = with_calls(calls);
    script.expect_send_err(refused(500));
    let log = Log::default();
    let command = FakeTool::new("run_command", Risk::Execute, &log).hanging();
    // Defer the second decision so it has no ToolCallStarted when the first is stopped.
    let mut later = FakeTool::new("later", Risk::Edit, &log);
    later.waits_for_earlier = true;
    let tools = registry(vec![command, later]);
    let (mut h, path) = start_with_tools(dir.path(), script, PermissionMode::FullAuto, tools).await;
    log.wait_for("start run_command slow").await;
    if !quit {
        h.send(Op::Interrupt);
        assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
    }
    h.finish().await;
    assert_eq!(log.lines(), ["start run_command slow"]);

    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send_err(refused(422))
        .expect_send(answer("a1"));
    let h = resume(snapshot(&path), script, None).await;
    let [closing, input]: [OutgoingMessage; 2] = h.sent().try_into().unwrap();
    h.finish().await;
    assert!(closing.no_generate);
    let OutgoingContent::ToolResults(results) = closing.content else {
        panic!("expected a closing")
    };
    assert_eq!(results.len(), calls.len());
    assert_eq!(results[0].tool_call_id, "c1");
    assert_eq!(results[0].status, ToolStatus::Rejected);
    let text = results[0].content.as_deref().unwrap();
    assert!(text.contains("unknown whether") && !text.contains("was not run"));
    let note = question(&input);
    assert!(note.contains("unknown whether") && note.contains("run_command \"slow\" (c1)"));
    assert!(!note.contains("(c2)"));
    results
}

const SLOW: (&str, &str, &str) = ("c1", "run_command", r#"{"command":"slow"}"#);

#[tokio::test]
async fn a_command_stopped_before_a_failed_closing_has_an_unknown_outcome_on_resume() {
    for quit in [false, true] {
        stopped_commands(&[SLOW], quit).await;
    }
}

#[tokio::test]
async fn only_the_unstarted_call_is_reported_as_not_run_after_an_interrupt() {
    let results = stopped_commands(&[SLOW, ("c2", "later", "{}")], false).await;
    assert_eq!(results[1].tool_call_id, "c2");
    assert_eq!(results[1].status, ToolStatus::Rejected);
    let text = results[1].content.as_deref().unwrap();
    assert!(text.contains("was not run") && !text.contains("unknown whether"));
}

#[tokio::test]
async fn a_refusal_survives_a_failed_question_and_expires_on_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let script = edit();
    script
        .expect_send_err(refused(500))
        .expect_send_err(refused(413))
        .expect_send_err(refused(500));
    let (mut h, path) = start(dir.path(), script).await;
    h.turn().await;
    h.input("next");
    assert!(matches!(h.turn().await.last(), Some(Event::Error { .. })));
    h.finish().await;

    let text = next_question(snapshot(&path), "a1", Some(&path)).await;
    assert!(text.contains("may not have reached you"));
    assert!(text.contains("edit_file \"a.txt\" (c1)"));
    let after = next_question(snapshot(&path), "a2", None).await;
    assert!(!after.contains("c1"));
}

#[tokio::test]
async fn rewinding_the_conversation_discards_the_note_but_rewinding_files_keeps_it() {
    for conversation in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let script = edit();
        script
            .expect_send_err(refused(500))
            .expect_send_err(refused(413))
            .expect_send_err(refused(500));
        let (mut h, path) = start(dir.path(), script).await;
        h.turn().await;
        h.input("next");
        h.turn().await;
        h.send(Op::Rewind(Box::new(Request {
            message: 1,
            to: conversation.then(|| Place {
                conversation: "conv-1".into(),
                parent: Some("older".into()),
                preamble: true,
            }),
            files: vec![],
        })));
        h.finish().await;
        let parent = if conversation { "older" } else { "a1" };
        let text = next_question(snapshot(&path), parent, None).await;
        assert_eq!(text.contains("edit_file \"a.txt\" (c1)"), !conversation);
    }
}

#[tokio::test]
async fn a_restart_between_headers_and_the_first_event_closes_with_the_saved_result() {
    let dir = tempfile::tempdir().unwrap();
    let script = edit();
    script.expect_send(ScriptedStream::new(Vec::<u8>::new()).hang());
    let (mut h, path) = start(dir.path(), script).await;
    h.until(|e| matches!(e, Event::ToolCallFinished { .. }))
        .await;
    wait_for_headers(&h).await;
    // Take the crash snapshot before shutdown commits the interrupted send.
    let state = snapshot(&path);
    h.finish().await;

    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "edit_file", "ok", None))
        .expect_send(answer("t1"));
    let h = resume(state, script, None).await;
    let sent = h.sent();
    assert!(sent[0].no_generate);
    let OutgoingContent::ToolResults(results) = &sent[0].content else {
        panic!("expected a closing")
    };
    assert_eq!(results[0].status, ToolStatus::Ok);
    let text = results[0].content.as_deref().unwrap();
    assert!(text.contains("edit_file done a.txt") && !text.contains("was not run"));
    assert!(!question(&sent[1]).contains("c1"));
    h.finish().await;
}

#[tokio::test]
async fn shutdown_warns_without_promising_delivery_and_the_next_run_has_the_note() {
    let dir = tempfile::tempdir().unwrap();
    let script = edit();
    script.expect_send(ScriptedStream::new(Vec::<u8>::new()).hang());
    let (mut h, path) = start(dir.path(), script).await;
    h.until(|e| matches!(e, Event::ToolCallFinished { .. }))
        .await;
    wait_for_headers(&h).await;
    h.send(Op::Shutdown);
    let events = h.turn().await;
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("c1") && !message.contains("сообщит модели"))));
    tokio::time::timeout(Duration::from_secs(5), h.engine.task)
        .await
        .unwrap()
        .unwrap();
    h.script.verify();
    let text = next_question(snapshot(&path), "a1", None).await;
    assert!(text.contains("edit_file \"a.txt\" (c1)"));
}

#[tokio::test(start_paused = true)]
async fn a_committed_closing_already_has_a_note_while_waiting_for_the_echo() {
    let dir = tempfile::tempdir().unwrap();
    let script = edit();
    script
        .expect_send_err(refused(500))
        .expect_send(ScriptedStream::new(Vec::<u8>::new()).hang());
    let (mut h, path) = start(dir.path(), script).await;
    h.turn().await;
    h.input("again");
    wait_for_headers(&h).await;
    let state = snapshot(&path);
    assert!(state.pending_calls.is_empty());
    tokio::time::advance(Duration::from_secs(91)).await;
    h.turn().await;
    h.finish().await;
    let text = next_question(state, "a1", None).await;
    assert!(text.contains("edit_file \"a.txt\" (c1)"));
}
