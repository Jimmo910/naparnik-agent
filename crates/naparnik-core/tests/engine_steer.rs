//! Messages typed while a turn runs: when the model gets them, and when they stay in the queue.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};

use common::{FakeTool, Harness, Log, budget, config, policy, registry, result, tool_msg};
use naparnik_api::{ApiError, ToolStatus};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Decision, Event, Op, Risk};
use naparnik_core::queue::Queued;
use naparnik_core::session::{JournalSink, SessionState};
use naparnik_testkit::fixtures::steer;
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

fn message(text: &str) -> Queued {
    Queued::Message(text.to_owned())
}

fn calls(calls: &[(&str, &str, &str)]) -> SseBuilder {
    SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", calls, "tool_calls", None)
}

const EDIT: [(&str, &str, &str); 1] = [("c1", "edit_file", r#"{"path":"a.txt"}"#)];

fn echo(status: &str) -> SseBuilder {
    SseBuilder::new().tool_message("t1", "a1", "c1", "edit_file", status, None)
}

fn answer(user: &str, parent: &str, assistant: &str) -> SseBuilder {
    SseBuilder::new()
        .user_echo(user, Some(parent))
        .assistant_start(assistant, user)
        .assistant_final(assistant, user, "Готово.", &[], "stop", None)
}

/// The texts of the turn's `UserMessage` events.
fn user_messages(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::UserMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Keeps the leaf of every state line.
#[derive(Clone, Default)]
struct Leaves(Arc<Mutex<Vec<Option<String>>>>);

impl JournalSink for Leaves {
    fn op(&mut self, _: &Op) -> std::io::Result<()> {
        Ok(())
    }
    fn event(&mut self, _: &Event) -> std::io::Result<()> {
        Ok(())
    }
    fn state(&mut self, state: &SessionState) -> std::io::Result<()> {
        self.0.lock().unwrap().push(state.leaf_uuid.clone());
        Ok(())
    }
}

async fn start(script: ScriptedBackend, log: &Log, mode: PermissionMode) -> Harness {
    let tools = registry(vec![
        FakeTool::new("read_note", Risk::ReadOnly, log),
        FakeTool::new("edit_file", Risk::Edit, log),
        FakeTool::new("run_command", Risk::Execute, log).hanging(),
    ]);
    Harness::start(script, tools, policy(mode), config()).await
}

#[tokio::test]
async fn a_cut_before_a_queued_message_checks_for_saved_results() {
    let script = ScriptedBackend::new();
    let content = serde_json::json!({"tool_call_id": "c1", "status": "ok", "content": "done"});
    script
        .expect_create("conv-1")
        .expect_send(calls(&EDIT))
        .expect_send(ScriptedStream::sse(echo("ok")).cut_after(0))
        .expect_saved(vec![naparnik_api::ConversationMessage {
            uuid: "t1".into(),
            parent_uuid: Some("a1".into()),
            role: "tool".into(),
            content,
            create_time: None,
        }])
        .expect_send(answer("u2", "t1", "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = start(script, &log, PermissionMode::FullAuto).await;
    h.engine.queue.push(message("дальше"));
    h.input("поправь");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::Error { .. })));
    assert_eq!(h.engine.queue.take_all(), [message("дальше")]);
    h.input("дальше");
    assert!(matches!(
        h.turn().await.last(),
        Some(Event::TurnCompleted { .. })
    ));
    let sent = h.sent();
    assert_eq!(sent.len(), 3);
    assert!(sent[1].no_generate);
    assert_eq!(sent[2], h.user(Some("t1"), "дальше"));
    assert_eq!(log.lines().len(), 2);
    h.finish().await;
}

/// The `steer` fixture: the results go without an answer, the message under them as the user's
/// own, and the event stands where the model got it.
#[tokio::test]
async fn a_message_reaches_the_model_after_the_running_calls() {
    let script = ScriptedBackend::new();
    script.expect_create("conv-1");
    for stream in steer::STREAMS {
        script.expect_send(ScriptedStream::new(stream));
    }
    script.always_budget(Ok(budget()));
    let mut h = start(script, &Log::default(), PermissionMode::Ask).await;
    let question = "Перескажи записки из plan-1.txt и plan-2.txt.";
    let remark = "Вторую записку не открывай.";
    h.input(question);
    h.engine.queue.push(message(remark));
    let events = h.turn().await;

    let sent = h.sent();
    let results = vec![result(
        "chatcmpl-tool-0000000000000d01",
        ToolStatus::Ok,
        Some("read_note done plan-1.txt"),
    )];
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0], h.user(None, question));
    assert_eq!(
        sent[1],
        tool_msg("00000000-0000-4000-8000-000000000b03", results).without_generation()
    );
    let json = serde_json::to_value(&sent[2]).unwrap();
    assert_eq!(json["role"], "user");
    assert_eq!(json["parent_uuid"], "00000000-0000-4000-8000-000000000b04");
    assert_eq!(json["tools"].as_array().map(Vec::len), Some(3));
    let content = json["content"].as_str().unwrap();
    assert!(content.starts_with("(The user sent this"), "{content}");
    assert!(content.ends_with(&format!("\n\n{remark}")), "{content}");

    assert_eq!(user_messages(&events), [question, remark]);
    let at = |pred: &dyn Fn(&Event) -> bool| events.iter().rposition(pred).unwrap();
    let called = at(&|e| matches!(e, Event::ToolCallFinished { .. }));
    let told = at(&|e| matches!(e, Event::UserMessage { .. }));
    let answered = at(&|e| matches!(e, Event::AssistantMessage { .. }));
    assert!(called < told && told < answered, "{events:?}");
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    h.finish().await;
}

/// Several calls and several messages: one list of results, one user message; a command and what
/// is behind it wait for the end of the turn.
#[tokio::test]
async fn messages_go_together_and_a_command_holds_the_rest() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls(&[
            ("c1", "read_note", r#"{"path":"a"}"#),
            ("c2", "read_note", r#"{"path":"b"}"#),
        ]))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", "read_note", "ok", None)
                .tool_message("t2", "t1", "c2", "read_note", "ok", None),
        )
        .expect_send(answer("u2", "t2", "a2"))
        .always_budget(Ok(budget()));
    let mut h = start(script, &Log::default(), PermissionMode::Ask).await;
    let status = Queued::Command("/status".to_owned());
    for entry in [
        message("раз"),
        message("два"),
        status.clone(),
        message("три"),
    ] {
        h.engine.queue.push(entry);
    }
    h.input("вопрос");
    let events = h.turn().await;
    assert_eq!(user_messages(&events), ["вопрос", "раз", "два"]);
    let json = serde_json::to_value(&h.sent()[2]).unwrap();
    assert_eq!(json["parent_uuid"], "t2");
    assert!(json["content"].as_str().unwrap().ends_with("раз\n\nдва"));
    assert_eq!(h.engine.queue.snapshot(), [status, message("три")]);
    h.finish().await;
}

/// A message does not answer the open question; it goes after the user's answer to it.
#[tokio::test]
async fn an_open_question_keeps_the_message_until_it_is_answered() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls(&EDIT))
        .expect_send(echo("rejected"))
        .expect_send(answer("u2", "t1", "a2"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = start(script, &log, PermissionMode::Ask).await;
    h.input("вопрос");
    let asked = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    h.engine.queue.push(message("y"));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(h.sent().len(), 1);
    h.send(Op::Approval {
        request_id: Harness::request_id(&asked),
        decision: Decision::Deny { comment: None },
    });
    let events = h.turn().await;
    assert_eq!(user_messages(&events), ["y"]);
    assert!(log.lines().is_empty(), "the call was refused");
    h.finish().await;
}

/// The server runs an accepted call only in the stream with the answer: the message waits.
#[tokio::test]
async fn an_accepted_server_call_goes_on_as_usual() {
    let server_call = "mcp__knowledge-hub__Search_ITS";
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls(&[("c1", server_call, "{}")]))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", server_call, "ok", Some("{}"))
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Готово.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let mut h = start(script, &Log::default(), PermissionMode::FullAuto).await;
    h.engine.queue.push(message("замечание"));
    h.input("вопрос");
    let events = h.turn().await;
    assert_eq!(user_messages(&events), ["вопрос"]);
    let accepted = vec![result("c1", ToolStatus::Accepted, None)];
    assert_eq!(h.sent()[1], tool_msg("a1", accepted));
    assert_eq!(h.engine.queue.snapshot(), [message("замечание")]);
    h.finish().await;
}

#[tokio::test]
async fn an_interrupt_leaves_the_message_in_the_queue() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls(&[("c1", "run_command", r#"{"command":"x"}"#)]))
        .expect_send(echo("rejected"))
        .always_budget(Ok(budget()));
    let log = Log::default();
    let mut h = start(script, &log, PermissionMode::FullAuto).await;
    h.input("вопрос");
    log.wait_for("start run_command x").await;
    h.engine.queue.push(message("замечание"));
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert_eq!(user_messages(&events), ["вопрос"]);
    assert_eq!(h.engine.queue.snapshot(), [message("замечание")]);
    h.finish().await;
}

/// The connection is lost between the results and the message: the message is the user's again,
/// was never shown as sent, and the journal and the next input go on from the stored results.
#[tokio::test]
async fn a_message_that_was_not_sent_comes_back_and_the_results_stay() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls(&EDIT))
        .expect_send(echo("ok"))
        .expect_send_err(ApiError::Network {
            message: "lost".to_owned(),
        })
        .expect_send(answer("u2", "t1", "a2"))
        .always_budget(Ok(budget()));
    let leaves = Leaves::default();
    let mut config = config();
    config.journal = Some(Box::new(leaves.clone()));
    let log = Log::default();
    let tools = registry(vec![FakeTool::new("edit_file", Risk::Edit, &log)]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config).await;
    for text in ["раз", "два"] {
        h.engine.queue.push(message(text));
    }
    h.input("вопрос");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::Error { .. })));
    assert_eq!(user_messages(&events), ["вопрос"]);
    assert_eq!(h.engine.queue.take_all(), [message("раз"), message("два")]);
    assert_eq!(
        leaves.0.lock().unwrap().last(),
        Some(&Some("t1".to_owned()))
    );

    h.input("дальше");
    h.turn().await;
    assert_eq!(h.sent().last(), Some(&h.user(Some("t1"), "дальше")));
    h.finish().await;
}
