//! Restart from the journal at different points in the delivery of tool results.

#![cfg(test)]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{FakeTool, Harness, Log, ROOT, budget, config, policy, registry};
use naparnik_api::{ApiError, OutgoingContent, OutgoingMessage, ToolContent, ToolStatus};
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::{Engine, MAX_PARALLEL_READS, ResumeState};
use naparnik_core::protocol::{Decision, Event, Op, Risk};
use naparnik_core::rewind::{Place, Request};
use naparnik_core::session::{JournalWriter, SessionMeta, read_journal};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

fn refused(status: u16) -> ApiError {
    ApiError::Http {
        status,
        error_type: None,
        message: "refused".into(),
        retry_after: None,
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

fn results_of(message: &OutgoingMessage) -> &[ToolContent] {
    let OutgoingContent::ToolResults(results) = &message.content else {
        panic!("expected tool results")
    };
    results
}

const BATCH_BYTES: usize = 512 * 1024;

#[tokio::test]
async fn eight_full_cyrillic_reads_and_a_short_error_fit_unchanged() {
    let ids: Vec<_> = (0..8).map(|i| format!("read-{i}")).collect();
    let mut calls: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), "read_file", r#"{"path":"module"}"#))
        .collect();
    calls.push(("missing", "read_file", r#"{"path":"absent"}"#));
    let script = with_calls(&calls);
    script.expect_send_err(refused(500));
    let files = common::Files::default();
    let module = "Я".repeat(30_000);
    files
        .lock()
        .unwrap()
        .insert("module".into(), module.clone());
    let tools = common::mem_tools(&files);
    let mut h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config()).await;
    h.input("read");
    h.turn().await;
    let sent = h.sent();
    let results = results_of(&sent[1]);
    assert_eq!(results.len(), 9);
    for (result, id) in results.iter().zip(&ids) {
        assert_eq!(result, &common::result(id, ToolStatus::Ok, Some(&module)));
    }
    assert_eq!(
        results[8],
        common::result("missing", ToolStatus::Error, Some("no such file"))
    );
    h.finish().await;
}

#[tokio::test]
async fn a_batch_cut_keeps_the_command_output_id_and_discourages_repetition() {
    let ids: Vec<_> = (0..10).map(|i| format!("read-{i}")).collect();
    let mut calls: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), "read_file", "{}"))
        .collect();
    calls.push(("cmd", "run_command", "{}"));
    calls.push(("bad", "read_file", "!"));
    let script = with_calls(&calls);
    script
        .expect_send_err(refused(500))
        .expect_send_err(refused(500));
    let log = Log::default();
    let mut read = FakeTool::new("read_file", Risk::ReadOnly, &log);
    read.output = "Я".repeat(29_999);
    let mut command = FakeTool::new("run_command", Risk::Execute, &log);
    let marker = "[… 123 characters omitted; command_output with id 7 gives the whole output in \
                  parts, offset or search starts one there …]";
    let part = "界".repeat(14_900);
    command.output = format!("exit code: 0\n{part}\n{marker}\n{part}");
    let tools = registry(vec![read, command]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config()).await;
    h.input("read");
    h.turn().await;
    h.input("continue");
    h.turn().await;
    let sent = h.sent();
    assert!(sent[2].no_generate);
    let error = "The call arguments are not JSON: expected value at line 1 column 1";
    for message in &sent[1..=2] {
        assert!(serde_json::to_vec(message).unwrap().len() <= BATCH_BYTES);
        let results = results_of(message);
        assert_eq!(
            results[11],
            common::result("bad", ToolStatus::Error, Some(error))
        );
        let command = results[10].content.as_deref().unwrap();
        assert_eq!(command.matches(marker).count(), 1);
        assert!(command.contains("truncated") && command.contains("Do not rerun"));
    }
    assert_eq!(
        log.lines()
            .iter()
            .filter(|s| s.starts_with("start run_command"))
            .count(),
        1
    );
    let results = results_of(&sent[1]);
    let read = results[0].content.as_deref().unwrap();
    let missing = 29_999 - read.matches('Я').count();
    assert!(read.contains(&format!("{missing} characters omitted")));
    assert!(read.contains("not shown"));
    h.finish().await;
}

#[tokio::test]
async fn a_batch_that_cannot_even_hold_the_ids_is_reported_and_does_not_block_input() {
    let dir = tempfile::tempdir().unwrap();
    let id = "c".repeat(BATCH_BYTES);
    let script = with_calls(&[(&id, "edit_file", r#"{"path":"a.txt"}"#)]);
    script.expect_send(answer("a1")).always_budget(Ok(budget()));
    let (mut h, _) = start(dir.path(), script).await;
    let events = h.turn().await;
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("слишком много места"))));
    assert_eq!(h.sent().len(), 1);
    h.input("continue");
    assert!(matches!(
        h.turn().await.last(),
        Some(Event::TurnCompleted { .. })
    ));
    assert!(question(&h.sent()[1]).contains("edit_file \"a.txt\""));
    h.finish().await;
}

#[tokio::test]
async fn large_reads_fit_in_one_message_even_after_restoring_the_previews() {
    let dir = tempfile::tempdir().unwrap();
    let ids: Vec<_> = (0..72).map(|i| format!("read-{i}")).collect();
    let calls: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), "read_file", "{}"))
        .collect();
    let script = with_calls(&calls);
    script.expect_send_err(refused(500));
    let mut read = FakeTool::new("read_file", Risk::ReadOnly, &Log::default());
    // Even the 2,000-character screen previews exceed the byte limit together.
    read.output = "🌍".repeat(1999);
    let preview = format!("{} ", read.output);
    let tools = registry(vec![read]);
    let (mut h, path) = start_with_tools(dir.path(), script, PermissionMode::FullAuto, tools).await;
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::Error { .. })));
    assert!(events.iter().any(|event| matches!(
        event, Event::ToolCallFinished { output_preview, .. } if output_preview == &preview
    )));
    let sent = h.sent();
    h.finish().await;

    let mut echoes = SseBuilder::new();
    let mut parent = "a1".to_owned();
    for id in &ids {
        let uuid = format!("echo-{id}");
        echoes = echoes.tool_message(&uuid, &parent, id, "read_file", "ok", None);
        parent = uuid;
    }
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(echoes)
        .expect_send(answer(&parent));
    let h = resume(snapshot(&path), script, None).await;
    let restored = h.sent();
    h.finish().await;
    assert!(restored[0].no_generate);
    assert_eq!(restored[1].parent_uuid.as_ref(), Some(&parent));
    for message in [&sent[1], &restored[0]] {
        assert!(serde_json::to_vec(message).unwrap().len() <= BATCH_BYTES);
        let results = results_of(message);
        assert_eq!(results.len(), ids.len());
        for (result, id) in results.iter().zip(&ids) {
            assert_eq!(&result.tool_call_id, id);
            assert_eq!(result.status, ToolStatus::Ok);
            let text = result.content.as_deref().unwrap();
            assert!(text.contains('🌍') && text.contains("truncated"));
            assert!(text.contains("smaller range") && text.contains("page"));
            assert_eq!(text.contains("previous session"), message.no_generate);
        }
    }
}

#[tokio::test]
async fn an_exact_fit_is_shortened_only_when_the_retry_adds_no_generate() {
    let dir = tempfile::tempdir().unwrap();
    let calls = [
        ("big", "read_file", r#"{"path":"big"}"#),
        ("small", "read_file", r#"{"path":"small"}"#),
        ("other", "read_file", r#"{"path":"other"}"#),
        ("more", "read_file", r#"{"path":"other"}"#),
        ("last", "read_file", r#"{"path":"other"}"#),
    ];
    let script = with_calls(&calls);
    script
        .expect_send_err(refused(500))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "big", "read_file", "ok", None)
                .tool_message("t2", "t1", "small", "read_file", "ok", None)
                .tool_message("t3", "t2", "other", "read_file", "ok", None)
                .tool_message("t4", "t3", "more", "read_file", "ok", None)
                .tool_message("t5", "t4", "last", "read_file", "ok", None),
        )
        .expect_send(answer("t5"))
        .always_budget(Ok(budget()));
    // Each control character takes six bytes on the wire.
    let big = "\u{1}".repeat(23_000);
    let other = "\u{2}".repeat(20_000);
    let body = common::tool_msg(
        "a1",
        vec![
            common::result("big", ToolStatus::Ok, Some(&big)),
            common::result("small", ToolStatus::Ok, Some("")),
            common::result("other", ToolStatus::Ok, Some(&other)),
            common::result("more", ToolStatus::Ok, Some(&other)),
            common::result("last", ToolStatus::Ok, Some(&other)),
        ],
    );
    let small = "x".repeat(BATCH_BYTES - serde_json::to_vec(&body).unwrap().len());
    let files = common::Files::default();
    files.lock().unwrap().extend([
        ("big".into(), big),
        ("small".into(), small),
        ("other".into(), other),
    ]);
    let tools = common::mem_tools(&files);
    let (mut h, _) = start_with_tools(dir.path(), script, PermissionMode::FullAuto, tools).await;
    assert!(matches!(h.turn().await.last(), Some(Event::Error { .. })));
    h.input("continue");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert!(!events.iter().any(|e| matches!(e, Event::Warning { .. })));
    let sent = h.sent();
    h.finish().await;
    assert_eq!(serde_json::to_vec(&sent[1]).unwrap().len(), BATCH_BYTES);
    assert!(sent[2].no_generate);
    assert!(serde_json::to_vec(&sent[2]).unwrap().len() <= BATCH_BYTES);
    let retry = results_of(&sent[2]);
    assert_eq!(retry[1..], results_of(&sent[1])[1..]);
    let cut = retry[0].content.as_deref().unwrap();
    assert!(cut.contains("truncated") && cut.chars().count() <= 23_000);
}

async fn resumed_closing(path: &Path) -> (Vec<ToolContent>, String) {
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send_err(refused(422))
        .expect_send(answer("a1"));
    let h = resume(snapshot(path), script, None).await;
    let [closing, input]: [OutgoingMessage; 2] = h.sent().try_into().unwrap();
    h.finish().await;
    assert!(closing.no_generate);
    (results_of(&closing).to_vec(), question(&input).to_owned())
}

async fn stopped_commands(calls: &[(&str, &str, &str)], quit: bool) -> Vec<ToolContent> {
    let dir = tempfile::tempdir().unwrap();
    let script = with_calls(calls);
    script.expect_send_err(refused(500));
    let log = Log::default();
    let command = FakeTool::new("run_command", Risk::Execute, &log).hanging();
    let tools = registry(vec![command]);
    let (mut h, path) = start_with_tools(dir.path(), script, PermissionMode::FullAuto, tools).await;
    log.wait_for("start run_command slow").await;
    if !quit {
        h.send(Op::Interrupt);
        assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
        let sent = h.sent();
        for queued in &results_of(&sent[1])[1..] {
            assert!(queued.content.as_deref().unwrap().contains("was not run"));
        }
    }
    h.finish().await;
    assert_eq!(log.lines(), ["start run_command slow"]);

    let (results, note) = resumed_closing(&path).await;
    assert_eq!(results.len(), calls.len());
    assert_eq!(results[0].tool_call_id, "c1");
    assert_eq!(results[0].status, ToolStatus::Rejected);
    let text = results[0].content.as_deref().unwrap();
    assert!(text.contains("unknown whether") && !text.contains("was not run"));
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
    let queued = ("c2", "run_command", r#"{"command":"queued"}"#);
    let results = stopped_commands(&[SLOW, queued], false).await;
    assert_eq!(results[1].tool_call_id, "c2");
    assert_eq!(results[1].status, ToolStatus::Rejected);
    let text = results[1].content.as_deref().unwrap();
    assert!(text.contains("was not run") && !text.contains("unknown whether"));
}

#[tokio::test]
async fn a_server_approval_queued_behind_a_command_was_never_sent() {
    let results = stopped_commands(&[SLOW, ("c2", "RenameChat", "{}")], false).await;
    assert_eq!(results[1].status, ToolStatus::Rejected);
    let text = results[1].content.as_deref().unwrap();
    assert!(text.contains("was not run") && !text.contains("unknown whether"));
}

#[tokio::test(start_paused = true)]
async fn interrupting_an_approval_send_after_the_first_attempt_keeps_it_uncertain() {
    let dir = tempfile::tempdir().unwrap();
    let script = with_calls(&[("c1", "RenameChat", "{}")]);
    script
        .expect_send_err(refused(409))
        .expect_send_err(refused(500));
    let (mut h, path) = start(dir.path(), script).await;
    // Stop while waiting for the retry, before the send returns a stream.
    h.until(|e| matches!(e, Event::ToolCallFinished { .. }))
        .await;
    assert_eq!(results_of(&h.sent()[1])[0].status, ToolStatus::Accepted);
    h.send(Op::Interrupt);
    assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
    h.finish().await;
    let (results, _) = resumed_closing(&path).await;
    let text = results[0].content.as_deref().unwrap();
    assert!(text.contains("unknown whether") && !text.contains("was not run"));
}

#[tokio::test]
async fn leaving_the_permission_question_does_not_start_the_command() {
    let escape = Op::Approval {
        request_id: 1,
        decision: Decision::Deny { comment: None },
    };
    for stop in [escape, Op::Interrupt, Op::Shutdown] {
        let dir = tempfile::tempdir().unwrap();
        let script = with_calls(&[SLOW]);
        script.expect_send_err(refused(500));
        let log = Log::default();
        let tools = registry(vec![FakeTool::new("run_command", Risk::Execute, &log)]);
        let (mut h, path) = start_with_tools(dir.path(), script, PermissionMode::Ask, tools).await;
        let events = h
            .until(|e| matches!(e, Event::ApprovalRequested { .. }))
            .await;
        assert_eq!(Harness::request_id(&events), 1);
        // Esc in the full-screen dialog denies the call. Ctrl+C interrupts the turn.
        if !matches!(stop, Op::Shutdown) {
            let denied = matches!(stop, Op::Approval { .. });
            h.send(stop);
            h.turn().await;
            let sent = h.sent();
            let result = &results_of(&sent[1])[0];
            assert_eq!(result.status, ToolStatus::Rejected);
            let text = result.content.as_deref().unwrap();
            let expected = if denied {
                "user refused"
            } else {
                "was not run"
            };
            assert!(text.contains(expected), "{text}");
        }
        h.finish().await;
        assert!(log.lines().is_empty());
        let (results, note) = resumed_closing(&path).await;
        assert_eq!(results[0].status, ToolStatus::Rejected);
        let text = results[0].content.as_deref().unwrap();
        assert!(text.contains("was not run") && !text.contains("unknown whether"));
        assert!(!note.contains("(c1)"));
    }
}

#[tokio::test]
async fn an_interrupted_parallel_batch_leaves_queued_reads_unstarted() {
    let dir = tempfile::tempdir().unwrap();
    let ids: Vec<_> = (0..=MAX_PARALLEL_READS)
        .map(|i| format!("read-{i}"))
        .collect();
    let calls: Vec<_> = ids
        .iter()
        .map(|id| (id.as_str(), "read_file", "{}"))
        .collect();
    let script = with_calls(&calls);
    script.expect_send_err(refused(500));
    let log = Log::default();
    let read = FakeTool::new("read_file", Risk::ReadOnly, &log).hanging();
    let tools = registry(vec![read]);
    let (mut h, path) = start_with_tools(dir.path(), script, PermissionMode::Ask, tools).await;
    log.wait_for("start read_file ").await;
    h.send(Op::Interrupt);
    h.turn().await;
    h.finish().await;
    assert_eq!(log.lines().len(), MAX_PARALLEL_READS);
    let (results, _) = resumed_closing(&path).await;
    for result in &results[..MAX_PARALLEL_READS] {
        let text = result.content.as_deref().unwrap();
        assert!(text.contains("unknown whether") && !text.contains("was not run"));
    }
    let queued = &results[MAX_PARALLEL_READS];
    assert!(queued.content.as_deref().unwrap().contains("was not run"));
}

#[tokio::test]
async fn a_refused_approval_is_not_an_unknown_outcome_even_after_a_restart() {
    for status in [401, 402, 403, 422] {
        let dir = tempfile::tempdir().unwrap();
        let script = with_calls(&[("c1", "RenameChat", "{}")]);
        script
            .expect_send_err(refused(status))
            .expect_send_err(refused(500));
        let (mut h, path) = start(dir.path(), script).await;
        h.turn().await;
        h.input("again");
        h.turn().await;
        let sent = h.sent();
        assert_eq!(results_of(&sent[1])[0].status, ToolStatus::Accepted);
        let retry = &results_of(&sent[2])[0];
        assert_eq!(retry.status, ToolStatus::Rejected);
        assert!(retry.content.as_deref().unwrap().contains("was not run"));
        h.finish().await;
        let (results, note) = resumed_closing(&path).await;
        let text = results[0].content.as_deref().unwrap();
        assert!(text.contains("was not run") && !text.contains("unknown whether"));
        assert!(!note.contains("c1"));
    }
}

#[tokio::test]
async fn a_failed_closing_after_a_failed_server_approval_keeps_the_outcome_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let script = with_calls(&[("c1", "RenameChat", "{}")]);
    script
        .expect_send_err(refused(500))
        .expect_send_err(refused(500));
    let (mut h, path) = start(dir.path(), script).await;
    h.turn().await;
    h.input("again");
    h.turn().await;
    let sent = h.sent();
    assert_eq!(results_of(&sent[1])[0].status, ToolStatus::Accepted);
    assert!(sent[2].no_generate);
    let retry = &results_of(&sent[2])[0];
    assert_eq!(retry.status, ToolStatus::Rejected);
    let text = retry.content.as_deref().unwrap();
    assert!(text.contains("unknown whether") && !text.contains("was not run"));
    h.finish().await;
    let (results, note) = resumed_closing(&path).await;
    assert_eq!(results[0].status, ToolStatus::Rejected);
    assert_eq!(&results[0], retry);
    assert!(note.contains("unknown whether") && note.contains("(c1)"));
}

#[tokio::test]
async fn a_side_question_carries_the_note_and_leaves_it_for_the_main_branch() {
    let dir = tempfile::tempdir().unwrap();
    let script = edit();
    script
        .expect_send_err(refused(500))
        .expect_send_err(refused(413))
        .expect_send_err(refused(500))
        .expect_send(SseBuilder::answer("side-u", "side-a", "Done"))
        .expect_budget(Ok(budget()))
        .expect_send(answer("a1"))
        .expect_budget(Ok(budget()));
    let (mut h, _) = start(dir.path(), script).await;
    h.turn().await;
    h.input("next");
    h.turn().await;
    h.send(Op::Btw {
        text: "side".into(),
    });
    h.turn().await;
    h.input("main");
    h.turn().await;
    let sent = h.sent();
    for (message, ending) in [(&sent[4], "side"), (&sent[5], "main")] {
        assert_eq!(message.parent_uuid.as_deref(), Some("a1"));
        let text = question(message);
        assert!(text.contains("edit_file \"a.txt\" (c1)") && text.ends_with(ending));
    }
    h.finish().await;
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
