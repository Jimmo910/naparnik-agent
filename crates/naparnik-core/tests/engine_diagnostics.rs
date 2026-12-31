//! What the service reports about a message (`diagnostics` of a packet): a line of the journal, and
//! one warning per turn when the message was attached elsewhere or calls were ignored.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{FakeTool, Harness, Log, ROOT, budget, config, policy, registry};
use naparnik_api::{ApiError, ConversationMessage, Diagnostics};
use naparnik_core::config::{PermissionMode, ServerToolsSettings};
use naparnik_core::engine::{Engine, EngineConfig, ResumeState};
use naparnik_core::protocol::{Event, Op, Risk};
use naparnik_core::rewind::{Place, Request};
use naparnik_core::session::{
    AnswerEnd, JournalRecord, JournalWriter, SessionMeta, StoppedAt, list_journal_files,
    read_journal, recap,
};
use naparnik_testkit::{BackendCall, ScriptedBackend, ScriptedStream, SseBuilder};
use serde_json::{Value, json};

const CALL: (&str, &str, &str) = ("c1", "read_file", r#"{"path":"a.txt"}"#);

/// An engine with the tool `read_file` that writes its journal under `data`.
async fn start(script: ScriptedBackend, data: &Path) -> Harness {
    start_with(script, data, config()).await
}

async fn start_with(script: ScriptedBackend, data: &Path, mut config: EngineConfig) -> Harness {
    script.always_budget(Ok(budget()));
    let meta = SessionMeta::new(ROOT.into(), ROOT.into(), "http://naparnik.test".into());
    config.journal = Some(Box::new(JournalWriter::create(data, &meta).unwrap()));
    let tool = FakeTool::new("read_file", Risk::ReadOnly, &Log::default());
    let ask = policy(PermissionMode::Ask);
    Harness::start(script, registry(vec![tool]), ask, config).await
}

/// The uuid of the message the tests call `name`.
fn id(name: &str) -> String {
    format!("{name:0<8}-0000-4000-8000-000000000000")
}

/// What a report calls that message: the first 8 characters of its uuid.
fn short(name: &str) -> String {
    id(name).chars().take(8).collect()
}

/// The echo of the user message `user` with these `diagnostics`, and the answer `assistant`.
fn answer(parent: Option<&str>, diagnostics: Value, user: &str, assistant: &str) -> SseBuilder {
    let (user, assistant) = (id(user), id(assistant));
    SseBuilder::new()
        .diagnostics(diagnostics)
        .user_echo(&user, parent.map(id).as_deref())
        .assistant_start(&assistant, &user)
        .assistant_final(&assistant, &user, "Готово.", &[], "stop", None)
}

/// The answer to a user message: the model calls `read_file`.
fn call_stream() -> SseBuilder {
    calls(CALL)
}

fn calls(call: (&str, &str, &str)) -> SseBuilder {
    let (user, assistant) = (id("u1"), id("a1"));
    SseBuilder::new()
        .user_echo(&user, None)
        .assistant_start(&assistant, &user)
        .assistant_final(&assistant, &user, "", &[call], "tool_calls", None)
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
    assert_eq!(h.sent()[1].parent_uuid, Some(id("a1")));
    h.finish().await;
    let expected = Diagnostics {
        reanchored: true,
        anchor: Some("a0".into()),
        branch_tail: Some("a9".into()),
        ..Diagnostics::default()
    };
    assert_eq!(journaled(tmp.path()), [expected]);
}

/// The three packets an answer begins with: the echo, the announcement and the first words.
fn begun(parent: Option<&str>, user: &str, assistant: &str) -> ScriptedStream {
    let (user, assistant) = (id(user), id(assistant));
    let begin = SseBuilder::new()
        .user_echo(&user, parent.map(id).as_deref())
        .assistant_start(&assistant, &user)
        .text(&assistant, "Нача");
    ScriptedStream::sse(begin)
}

/// An answer that begins and goes on for ever.
fn endless(parent: Option<&str>, user: &str, assistant: &str) -> ScriptedStream {
    begun(parent, user, assistant).hang()
}

fn no_network() -> ApiError {
    ApiError::Network {
        message: "сбой".into(),
    }
}

/// The message sent under `anchor` went behind `tail`; both are shortened, as the service does it.
fn moved(anchor: &str, tail: &str) -> Value {
    json!({"reanchored": true, "anchor": short(anchor), "branch_tail": short(tail)})
}

fn saved(name: &str, parent: Option<&str>, role: &str) -> ConversationMessage {
    ConversationMessage {
        uuid: id(name),
        parent_uuid: parent.map(id),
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
    assert_eq!(parents, [None, Some(id("u1")), Some(id("a2"))]);
    h.finish().await;
    assert_eq!(journaled(tmp.path()).len(), 2);
}

/// A whole uuid names its message too; a value shorter than the service sends names none.
#[tokio::test]
async fn a_whole_uuid_is_recognised_and_a_cut_one_is_not() {
    let cut = |name: &str| -> String { id(name).chars().take(7).collect() };
    // The anchor, the tail, whether the conversation is looked at, the number of warnings.
    let cases = [
        (id("u1"), id("a1"), false, 0),
        (cut("u1"), short("a1"), false, 1),
        (String::new(), short("a1"), false, 1),
        (short("u1"), cut("a1"), true, 1),
        (short("u1"), String::new(), true, 1),
    ];
    for (anchor, tail, looked_up, expected) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let script = ScriptedBackend::new();
        let report = json!({"reanchored": true, "anchor": anchor, "branch_tail": tail});
        script
            .expect_create("conv-1")
            .expect_send(endless(None, "u1", "a1"))
            .expect_send(answer(Some("a1"), report, "u2", "a2"));
        if looked_up {
            script.expect_saved(vec![
                saved("u1", None, "user"),
                saved("a1", Some("u1"), "assistant"),
            ]);
        }
        let mut h = start(script, tmp.path()).await;
        h.input("раз");
        stop_the_answer(&mut h).await;
        h.input("два");
        let events = h.turn().await;
        assert!(completed(&events), "{events:?}");
        assert_eq!(warnings(&events).len(), expected, "{anchor:?} {tail:?}");
        h.finish().await;
    }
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
        // The stopped answer is there, but the tail is the beginning of another message.
        (
            Ok(vec![
                question(),
                saved("a1", Some("u1"), "assistant"),
                saved("x0", Some("a1"), "user"),
                saved("x1", Some("x0"), "assistant"),
            ]),
            1,
        ),
        (Ok(vec![question(), saved("x1", Some("u1"), "user")]), 1),
        (Ok(vec![question()]), 1),
        (Err(no_network()), 1),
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

async fn fail_the_turn(h: &mut Harness) {
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::Error { .. })),
        "{events:?}"
    );
}

/// The network cuts the answer and the look at the conversation brings nothing: the place is
/// remembered as after a stop by the user, and the same rule holds for the next message.
#[tokio::test]
async fn a_message_behind_an_answer_cut_by_the_network_is_no_warning() {
    let question = || saved("u1", None, "user");
    let other = || saved("x0", Some("u1"), "user");
    let partial = |uuid: &str, parent: &str| saved(uuid, Some(parent), "assistant");
    // How many packets came, what the look after the cut found (`None`: it failed), the report on
    // the next message, what the look after it finds (`None`: there is none), the warnings.
    let cases = [
        (3, None, moved("u1", "a1"), None, 0),
        (3, Some(vec![question()]), moved("u1", "a1"), None, 0),
        // Cut before the announcement: the program does not know the uuid of the answer.
        (
            1,
            None,
            moved("u1", "a1"),
            Some(vec![question(), partial("a1", "u1")]),
            0,
        ),
        // Somebody else wrote there.
        (
            3,
            None,
            moved("u1", "x1"),
            Some(vec![question(), other(), partial("x1", "x0")]),
            1,
        ),
        (3, None, moved("a0", "a1"), None, 1),
    ];
    for (packets, found, report, looked_up, expected) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let script = ScriptedBackend::new();
        let case = format!("{packets} {found:?} {report}");
        script
            .expect_create("conv-1")
            .expect_send(begun(None, "u1", "a1").cut_after(packets));
        match found {
            Some(list) => script.expect_saved(list),
            None => script.expect_get_conversation(Err(no_network())),
        };
        script.expect_send(answer(Some("a1"), report, "u2", "a2"));
        if let Some(list) = looked_up {
            script.expect_saved(list);
        }
        let mut h = start(script, tmp.path()).await;
        h.input("раз");
        fail_the_turn(&mut h).await;
        h.input("два");
        let events = h.turn().await;
        assert!(completed(&events), "{events:?}");
        assert_eq!(warnings(&events).len(), expected, "{case}: {events:?}");
        assert_eq!(h.sent()[1].parent_uuid, Some(id("u1")));
        h.finish().await;
    }
}

/// The first message, whose answer calls the server tool `srv`; the user stops the turn while the
/// tool runs. `then`: what the service answers afterwards.
async fn stopped_server_call(data: &Path, then: impl FnOnce(&ScriptedBackend)) -> Harness {
    let mut h = server_call(data, ScriptedStream::hang, then).await;
    h.until(|e| matches!(e, Event::ServerToolProgress { .. }))
        .await;
    h.send(Op::Interrupt);
    assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
    h
}

/// The first message, whose answer calls the server tool `srv`. `end`: how the stream ends behind
/// the progress of the tool.
async fn server_call(
    data: &Path,
    end: impl FnOnce(ScriptedStream) -> ScriptedStream,
    then: impl FnOnce(&ScriptedBackend),
) -> Harness {
    let script = ScriptedBackend::new();
    let progress = SseBuilder::new().progress("s1", "srv");
    script
        .expect_create("conv-1")
        .expect_send(calls(("s1", "srv", "{}")))
        .expect_send(end(ScriptedStream::sse(progress)));
    then(&script);
    let mut config = config();
    config.server_tools = ServerToolsSettings {
        auto_accept: vec!["srv".into()],
        max_auto_accept_in_row: 5,
        always_ask: false,
    };
    let h = start_with(script, data, config).await;
    h.input("раз");
    h
}

/// The saved result of the call `call`.
fn saved_result(uuid: &str, parent: &str, call: &str) -> ConversationMessage {
    ConversationMessage {
        content: json!({"content": "r", "tool_call_id": call, "name": "srv", "status": "ok"}),
        ..saved(uuid, Some(parent), "tool")
    }
}

/// The service finishes the tool and puts the next message behind its result.
#[tokio::test]
async fn a_message_behind_the_result_of_a_stopped_server_call_is_no_warning() {
    let cases = [
        (saved_result("t1", "a1", "s1"), 0),
        // The result of another call, a result that stands elsewhere, and a message of somebody else.
        (saved_result("t1", "a1", "s9"), 1),
        (saved_result("t1", "x1", "s1"), 1),
        (saved("t1", Some("a1"), "user"), 1),
    ];
    for (tail, expected) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let found = format!("{tail:?}");
        let mut h = stopped_server_call(tmp.path(), |script| {
            script
                .expect_send(answer(Some("t1"), moved("a1", "t1"), "u2", "a2"))
                .expect_saved(vec![saved("a1", Some("u1"), "assistant"), tail]);
        })
        .await;
        h.input("два");
        let events = h.turn().await;
        assert!(completed(&events), "{events:?}");
        assert_eq!(warnings(&events).len(), expected, "{found}");
        assert_eq!(h.sent()[2].parent_uuid, Some(id("a1")));
        h.finish().await;
    }
}

/// The network is cut while the service runs an accepted call.
#[tokio::test]
async fn a_message_behind_the_result_of_a_cut_server_call_is_no_warning() {
    for (call, expected) in [("s1", 0), ("s9", 1)] {
        let tmp = tempfile::tempdir().unwrap();
        let cut = |stream: ScriptedStream| stream.cut_after(1);
        let mut h = server_call(tmp.path(), cut, |script| {
            script
                .expect_get_conversation(Err(no_network()))
                .expect_send(answer(Some("t1"), moved("a1", "t1"), "u2", "a2"))
                .expect_saved(vec![saved_result("t1", "a1", call)]);
        })
        .await;
        fail_the_turn(&mut h).await;
        h.input("два");
        let events = h.turn().await;
        assert!(completed(&events), "{events:?}");
        assert_eq!(warnings(&events).len(), expected, "{call}: {events:?}");
        h.finish().await;
    }
}

/// The network is cut while the results of the program's own tools are sent: the service has put
/// the next message behind them, which the rule does not cover.
#[tokio::test]
async fn a_message_behind_the_results_of_a_cut_send_is_a_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call_stream())
        .expect_send(ScriptedStream::sse(after_result(json!(null))).cut_after(0))
        .expect_get_conversation(Err(no_network()))
        // No echo and a failed lookup: the next input tries to close the call first.
        // The service already has the result and refuses the repeat.
        .expect_send_err(ApiError::Http {
            status: 400,
            error_type: None,
            message: "already closed".into(),
            retry_after: None,
        })
        .expect_send(answer(Some("t1"), moved("a1", "t1"), "u2", "a2"))
        .expect_saved(vec![saved_result("t1", "a1", "c1")]);
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    fail_the_turn(&mut h).await;
    h.input("два");
    let events = h.turn().await;
    assert!(completed(&events), "{events:?}");
    let shown = warnings(&events);
    assert_eq!(shown.len(), 2, "{events:?}");
    assert!(shown[0].contains("already closed"));
    assert!(shown[1].contains("не к тому месту диалога"));
    let sent = h.sent();
    assert_eq!(sent[2], sent[1].clone().without_generation());
    assert_eq!(sent[3].parent_uuid, Some(id("a1")));
    h.finish().await;
}

/// The next answer is stopped too: the user is warned, and the service is not asked about the place.
#[tokio::test]
async fn a_moved_message_that_is_stopped_too_is_a_warning_without_a_look() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    let second = SseBuilder::new()
        .diagnostics(moved("u1", "x1"))
        .user_echo(&id("u2"), Some(&id("x1")))
        .assistant_start(&id("a2"), &id("u2"))
        .text(&id("a2"), "Нача");
    script
        .expect_create("conv-1")
        .expect_send(endless(None, "u1", "a1"))
        .expect_send(ScriptedStream::sse(second).hang());
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    stop_the_answer(&mut h).await;
    h.input("два");
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert_eq!(warnings(&events).len(), 1, "{events:?}");
    h.finish().await;
}

/// The answer is on screen, but Esc during the lookup must still stop the turn.
#[tokio::test]
async fn an_interrupt_of_the_look_stops_the_turn_after_a_finished_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(endless(None, "u1", "a1"))
        .expect_send(answer(Some("x1"), moved("u1", "x1"), "u2", "a2"))
        .expect_get_that_hangs();
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    stop_the_answer(&mut h).await;
    h.input("два");
    interrupt_the_look(&h).await;
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, Event::Budget { .. })));
    assert_eq!(warnings(&events).len(), 1, "{events:?}");
    h.finish().await;
}

/// The same when the answer calls a tool: the turn is not over, so it is stopped.
#[tokio::test]
async fn an_interrupt_of_the_look_stops_the_calls_of_the_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    let (user, assistant, result) = (id("u2"), id("a2"), id("t1"));
    let second = SseBuilder::new()
        .diagnostics(moved("u1", "x1"))
        .user_echo(&user, Some(&id("x1")))
        .assistant_start(&assistant, &user)
        .assistant_final(&assistant, &user, "", &[CALL], "tool_calls", None);
    let closed =
        SseBuilder::new().tool_message(&result, &assistant, "c1", "read_file", "rejected", None);
    script
        .expect_create("conv-1")
        .expect_send(endless(None, "u1", "a1"))
        .expect_send(second)
        .expect_get_that_hangs()
        .expect_send(closed);
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    stop_the_answer(&mut h).await;
    h.input("два");
    interrupt_the_look(&h).await;
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");
    h.finish().await;
}

/// Waits for the request for the conversation, then interrupts.
async fn interrupt_the_look(h: &Harness) {
    let asked = |call: &BackendCall| matches!(call, BackendCall::GetConversation { .. });
    while !h.script.calls().iter().any(asked) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    h.send(Op::Interrupt);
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
            parent: Some(id("a1")),
            preamble: false,
        }),
        files: Vec::new(),
    }))
}

/// The service took the message and has not answered anything, not even with the echo.
fn silent() -> ScriptedStream {
    ScriptedStream::new(Vec::<u8>::new()).hang()
}

/// Interrupts the turn when so many messages have been sent.
async fn stop_after_sending(h: &mut Harness, messages: usize) {
    while h.sent().len() < messages {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    h.send(Op::Interrupt);
    assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
}

/// The second message was stopped before its echo: its place is the one the rewind goes to.
#[tokio::test]
async fn a_rewind_forgets_the_stopped_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(answer(None, json!(null), "u1", "a1"))
        .expect_send(silent())
        .expect_send(answer(Some("x1"), moved("a1", "x1"), "u3", "a3"));
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    h.turn().await;
    h.input("два");
    stop_after_sending(&mut h, 2).await;
    h.send(back_to_the_first_answer());
    h.input("три");
    assert_eq!(warnings(&h.turn().await).len(), 1);
    h.finish().await;
}

/// Two messages, the answer `a2` to the second one stopped (before the echo of the message unless
/// `echoed`), then `then`; the state a resume finds.
async fn left_after_a_stop(echoed: bool, then: Option<Op>) -> ResumeState {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    let second = if echoed {
        endless(Some("a1"), "u2", "a2")
    } else {
        silent()
    };
    script
        .expect_create("conv-1")
        .expect_send(answer(None, json!(null), "u1", "a1"))
        .expect_send(second);
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    h.turn().await;
    h.input("два");
    if echoed {
        stop_the_answer(&mut h).await;
    } else {
        stop_after_sending(&mut h, 2).await;
    }
    if let Some(op) = then {
        h.send(op);
        h.until(|e| matches!(e, Event::Notice { .. })).await;
    }
    h.finish().await;
    state_left(tmp.path())
}

/// The state a resume finds in the only journal under `data`.
fn state_left(data: &Path) -> ResumeState {
    let journal = read_journal(&list_journal_files(data)[0].path).unwrap();
    ResumeState::from_journal(&journal).unwrap()
}

/// The events of the first message after a resume; the service moves it behind `tail`. `looked_up`:
/// what the program finds when it looks at the conversation because of that; empty: it does not.
async fn first_after_resume(
    state: ResumeState,
    tail: &str,
    looked_up: Vec<ConversationMessage>,
) -> Vec<Event> {
    let leaf = state.leaf_uuid.clone().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_get_conversation(Ok(()))
        .expect_send(answer(Some(tail), moved(&leaf, tail), "u3", "a3"))
        .always_budget(Ok(budget()));
    if !looked_up.is_empty() {
        script.expect_saved(looked_up);
    }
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
    // Before the echo the leaf is `a1` already, so only the rewind says that the stop is over.
    for echoed in [true, false] {
        let state = left_after_a_stop(echoed, Some(back_to_the_first_answer())).await;
        assert_eq!(state.leaf_uuid, Some(id("a1")));
        assert_eq!(state.stopped, None, "echoed: {echoed}");
        let events = first_after_resume(state, "a2", Vec::new()).await;
        assert_eq!(warnings(&events).len(), 1, "{events:?}");
    }
}

/// The turn was stopped while the results of the calls were being sent. They are sent again to close
/// the calls, and the next message goes under them: nothing is left of the stop there.
#[tokio::test]
async fn a_resume_after_a_stop_of_the_results_still_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    let busy = ApiError::Http {
        status: 409,
        error_type: Some("conflict".into()),
        message: "занято".into(),
        retry_after: None,
    };
    let (result, assistant) = (id("t1"), id("a1"));
    let closed =
        SseBuilder::new().tool_message(&result, &assistant, "c1", "read_file", "ok", Some("r"));
    script
        .expect_create("conv-1")
        .expect_send(call_stream())
        .expect_send_err(busy)
        .expect_send(closed);
    let mut config = config();
    // The pause before the second attempt lasts until the user stops the turn.
    config.sleep = Arc::new(|_| Box::pin(std::future::pending::<()>()));
    let mut h = start_with(script, tmp.path(), config).await;
    h.input("раз");
    stop_after_sending(&mut h, 2).await;
    h.finish().await;

    let state = state_left(tmp.path());
    assert_eq!(state.leaf_uuid, Some(id("t1")));
    assert_eq!(state.stopped, None);
    let events = first_after_resume(state, "x1", Vec::new()).await;
    assert_eq!(warnings(&events).len(), 1, "{events:?}");
}

/// The accepted call is in the journal too: its result is expected after a resume.
#[tokio::test]
async fn a_resumed_session_remembers_the_stopped_server_call() {
    let tmp = tempfile::tempdir().unwrap();
    let h = stopped_server_call(tmp.path(), |_| {}).await;
    h.finish().await;
    let state = state_left(tmp.path());
    assert_eq!(state.leaf_uuid, Some(id("a1")));
    let result = saved_result("t1", "a1", "s1");
    let events = first_after_resume(state, "t1", vec![result]).await;
    assert_eq!(warnings(&events), Vec::<&str>::new());
}

/// The program was closed after the stop: the resumed session knows of it from the journal.
#[tokio::test]
async fn a_resumed_session_remembers_the_stopped_answer() {
    let state = left_after_a_stop(true, None).await;
    assert_eq!(state.leaf_uuid, Some(id("u2")));
    let events = first_after_resume(state, "a2", Vec::new()).await;
    assert_eq!(warnings(&events), Vec::<&str>::new());
}

/// The shown texts of the answers that the only journal under `data` has as stopped or cut.
fn cut_texts(data: &Path) -> Vec<String> {
    let journal = read_journal(&list_journal_files(data)[0].path).unwrap();
    let records = journal.records.into_iter();
    records
        .filter_map(|r| match r {
            JournalRecord::CutAnswer { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// The end of the last answer in the only journal under `data`, as the recap has it.
fn answer_end(data: &Path) -> AnswerEnd {
    recap(&read_journal(&list_journal_files(data)[0].path).unwrap()).answer_end
}

/// An error packet behind the first words: what was shown is kept, and the next message goes behind
/// what the service kept without a warning.
#[tokio::test]
async fn an_answer_that_ends_with_an_error_is_kept_as_cut() {
    let tmp = tempfile::tempdir().unwrap();
    let (user, assistant) = (id("u1"), id("a1"));
    let failed = SseBuilder::new()
        .user_echo(&user, None)
        .assistant_start(&assistant, &user)
        .text(&assistant, "Нача")
        .error("llm", "модель недоступна");
    let script = ScriptedBackend::new();
    script.expect_create("conv-1").expect_send(failed);
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    fail_the_turn(&mut h).await;
    h.finish().await;
    assert_eq!(cut_texts(tmp.path()), ["Нача"]);
    assert_eq!(answer_end(tmp.path()), AnswerEnd::Cut);
    let state = state_left(tmp.path());
    let place = StoppedAt {
        leaf: Some(user),
        answer: Some(assistant),
        accepted: Vec::new(),
    };
    assert_eq!(state.stopped, Some(place));
    let events = first_after_resume(state, "a1", Vec::new()).await;
    assert_eq!(warnings(&events), Vec::<&str>::new());
}

/// What a front end is given to show of the answers in a turn.
fn answer_events(events: &[Event]) -> Vec<&Event> {
    let of_an_answer = |event: &&Event| {
        matches!(
            event,
            Event::TextDelta { .. }
                | Event::ReasoningDelta { .. }
                | Event::AssistantMessage { .. }
                | Event::Notice { .. }
        )
    };
    events.iter().filter(of_an_answer).collect()
}

/// An error packet behind the announcement of the answer, or behind reasoning alone: no text was
/// shown, and the record of the cut answer is empty. The place is remembered all the same.
#[tokio::test]
async fn an_error_before_the_first_words_keeps_an_empty_cut_answer() {
    let (user, assistant) = (id("u1"), id("a1"));
    let announced = SseBuilder::new()
        .user_echo(&user, None)
        .assistant_start(&assistant, &user);
    let reasoned = announced.clone().reasoning(&assistant, "думаю");
    let thought = Event::ReasoningDelta {
        text: "думаю".into(),
    };
    for (stream, shown) in [(announced, Vec::new()), (reasoned, vec![&thought])] {
        let tmp = tempfile::tempdir().unwrap();
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(stream.error("llm", "модель недоступна"));
        let mut h = start(script, tmp.path()).await;
        h.input("раз");
        let events = h.turn().await;
        h.finish().await;
        let failed = matches!(events.last(), Some(Event::Error { .. }));
        assert!(failed, "{events:?}");
        assert_eq!(answer_events(&events), shown);
        assert_eq!(cut_texts(tmp.path()), [""]);
        let state = state_left(tmp.path());
        let place = StoppedAt {
            leaf: Some(user.clone()),
            answer: Some(assistant.clone()),
            accepted: Vec::new(),
        };
        assert_eq!(state.stopped, Some(place));
        let events = first_after_resume(state, "a1", Vec::new()).await;
        assert_eq!(warnings(&events), Vec::<&str>::new());
    }
}

/// The error comes in the answer that follows the result of a tool: only that answer is cut, and
/// the place of the stop is behind the result.
#[tokio::test]
async fn an_error_in_a_later_step_of_the_turn_cuts_only_its_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let (assistant, result, second) = (id("a1"), id("t1"), id("a2"));
    let failed = SseBuilder::new()
        .tool_message(&result, &assistant, "c1", "read_file", "ok", Some("r"))
        .assistant_start(&second, &result)
        .text(&second, "Нача")
        .error("llm", "модель недоступна");
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call_stream())
        .expect_send(failed);
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    let events = h.turn().await;
    h.finish().await;
    let failed = matches!(events.last(), Some(Event::Error { .. }));
    assert!(failed, "{events:?}");
    // The whole answer with the call, then the words of the next one.
    let shown = answer_events(&events);
    assert!(
        matches!(
            shown.as_slice(),
            [Event::AssistantMessage { tool_calls, .. }, Event::TextDelta { text }]
                if tool_calls.len() == 1 && text == "Нача"
        ),
        "{shown:?}"
    );
    assert_eq!(cut_texts(tmp.path()), ["Нача"]);
    assert_eq!(answer_end(tmp.path()), AnswerEnd::Cut);
    let state = state_left(tmp.path());
    let place = StoppedAt {
        leaf: Some(result),
        answer: Some(second),
        accepted: Vec::new(),
    };
    assert_eq!(state.stopped, Some(place));
    let events = first_after_resume(state, "a2", Vec::new()).await;
    assert_eq!(warnings(&events), Vec::<&str>::new());
}

/// An error packet before the answer begins, and one behind a whole answer: nothing was cut.
#[tokio::test]
async fn an_error_outside_an_answer_cuts_nothing() {
    let echo = SseBuilder::new().user_echo(&id("u1"), None);
    for stream in [echo, answer(None, json!(null), "u1", "a1")] {
        let tmp = tempfile::tempdir().unwrap();
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(stream.error("llm", "модель недоступна"));
        let mut h = start(script, tmp.path()).await;
        h.input("раз");
        fail_the_turn(&mut h).await;
        h.finish().await;
        assert_eq!(cut_texts(tmp.path()), Vec::<String>::new());
        assert_eq!(answer_end(tmp.path()), AnswerEnd::Whole);
        assert_eq!(state_left(tmp.path()).stopped, None);
    }
}

/// The answer is taken from the conversation after the cut: nothing is left of the stop, and the
/// journal says that the answer may be cut.
#[tokio::test]
async fn a_recovered_answer_leaves_no_place_of_a_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let whole = ConversationMessage {
        content: json!({"content": "Начало и конец."}),
        ..saved("a1", Some("u1"), "assistant")
    };
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(begun(None, "u1", "a1").cut_after(3))
        .expect_saved(vec![saved("u1", None, "user"), whole]);
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    fail_the_turn(&mut h).await;
    h.finish().await;
    assert_eq!(cut_texts(tmp.path()), Vec::<String>::new());
    assert_eq!(answer_end(tmp.path()), AnswerEnd::PerhapsCut);
    let state = state_left(tmp.path());
    assert_eq!(state.leaf_uuid, Some(id("a1")));
    assert_eq!(state.stopped, None);
}

/// The program was closed after a cut whose look failed: the journal has the place too.
#[tokio::test]
async fn a_resumed_session_remembers_the_answer_cut_by_the_network() {
    let tmp = tempfile::tempdir().unwrap();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(begun(None, "u1", "a1").cut_after(3))
        .expect_get_conversation(Err(no_network()));
    let mut h = start(script, tmp.path()).await;
    h.input("раз");
    fail_the_turn(&mut h).await;
    h.finish().await;
    assert_eq!(cut_texts(tmp.path()), ["Нача"]);
    let state = state_left(tmp.path());
    let place = StoppedAt {
        leaf: Some(id("u1")),
        answer: Some(id("a1")),
        accepted: Vec::new(),
    };
    assert_eq!(state.stopped, Some(place));
    let events = first_after_resume(state, "a1", Vec::new()).await;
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
