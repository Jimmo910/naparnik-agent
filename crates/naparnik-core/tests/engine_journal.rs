//! The engine writes the session journal through [`JournalSink`]: user ops, every event, and the
//! state whenever it changes; a write error switches the journal off with one warning.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};

use common::{FakeTool, Harness, Log, budget, config, policy, registry};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Decision, Event, Op, Risk};
use naparnik_core::session::{JournalSink, PendingCall, SessionState, UnconfirmedCall};
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

#[derive(Debug, Clone, PartialEq)]
enum Line {
    Op(Op),
    Event(Event),
    State(SessionState),
}

/// Records every call; fails every call from the `fail_from`-th on (counting from 0).
#[derive(Clone, Default)]
struct RecordingSink {
    lines: Arc<Mutex<Vec<Line>>>,
    calls: Arc<Mutex<usize>>,
    fail_from: Option<usize>,
}

impl RecordingSink {
    fn lines(&self) -> Vec<Line> {
        self.lines.lock().unwrap().clone()
    }

    fn calls(&self) -> usize {
        *self.calls.lock().unwrap()
    }

    fn put(&mut self, line: Line) -> std::io::Result<()> {
        let mut calls = self.calls.lock().unwrap();
        *calls += 1;
        if self.fail_from.is_some_and(|n| *calls > n) {
            return Err(std::io::Error::other("disk full"));
        }
        self.lines.lock().unwrap().push(line);
        Ok(())
    }
}

impl JournalSink for RecordingSink {
    fn op(&mut self, op: &Op) -> std::io::Result<()> {
        self.put(Line::Op(op.clone()))
    }

    fn event(&mut self, event: &Event) -> std::io::Result<()> {
        self.put(Line::Event(event.clone()))
    }

    fn state(&mut self, state: &SessionState) -> std::io::Result<()> {
        self.put(Line::State(state.clone()))
    }
}

fn calls_stream() -> SseBuilder {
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

fn after_results() -> SseBuilder {
    SseBuilder::new()
        .tool_message("t1", "a1", "c1", "edit_file", "ok", None)
        .assistant_start("a2", "t1")
        .assistant_final("a2", "t1", "Готово.", &[], "stop", None)
}

fn state(
    conversation: Option<&str>,
    leaf: Option<&str>,
    pending: &[(&str, &str)],
    preamble_due: bool,
    mode: PermissionMode,
) -> SessionState {
    SessionState {
        conversation_uuid: conversation.map(str::to_owned),
        leaf_uuid: leaf.map(str::to_owned),
        unconfirmed_calls: Vec::new(),
        pending_calls: pending
            .iter()
            .map(|(id, name)| PendingCall {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
            })
            .collect(),
        preamble_due,
        mode,
        title: None,
        extra_dirs: Vec::new(),
    }
}

#[tokio::test]
#[expect(clippy::too_many_lines)] // gates: existing offender
async fn journal_gets_user_ops_every_event_and_state_changes() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(calls_stream())
        .expect_send(after_results())
        .always_budget(Ok(budget()));
    let sink = RecordingSink::default();
    let mut config = config();
    config.journal = Some(Box::new(sink.clone()));
    let log = Log::default();
    let tools = registry(vec![FakeTool::new("edit_file", Risk::Edit, &log)]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::Ask), config).await;

    h.input("поправь");
    let mut events = vec![];
    let first = h
        .until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await;
    let request_id = Harness::request_id(&first);
    events.extend(first);
    h.send(Op::Approval {
        request_id,
        decision: Decision::Allow,
    });
    events.extend(h.turn().await);
    h.send(Op::SetMode {
        mode: PermissionMode::AutoEdit,
    });
    h.send(Op::NewConversation);
    h.send(Op::Interrupt);
    h.finish().await;

    let lines = sink.lines();
    let ops: Vec<&Op> = lines
        .iter()
        .filter_map(|l| match l {
            Line::Op(op) => Some(op),
            _ => None,
        })
        .collect();
    // Interrupt and Shutdown are not user ops of the journal.
    assert_eq!(
        ops,
        [
            &Op::UserInput {
                text: "поправь".into()
            },
            &Op::Approval {
                request_id,
                decision: Decision::Allow
            },
            &Op::SetMode {
                mode: PermissionMode::AutoEdit
            },
            &Op::NewConversation,
        ]
    );
    // Every event the front end saw, in the same order (the sink drops deltas itself).
    let journaled: Vec<Event> = lines
        .iter()
        .filter_map(|l| match l {
            Line::Event(e) => Some(e.clone()),
            _ => None,
        })
        .collect();
    assert!(matches!(journaled[0], Event::SessionStarted { .. }));
    assert_eq!(&journaled[1..], &events[..]);
    // The input comes before the events it caused.
    let input_at = lines
        .iter()
        .position(|l| matches!(l, Line::Op(Op::UserInput { .. })));
    let message_at = lines
        .iter()
        .position(|l| matches!(l, Line::Event(Event::UserMessage { .. })));
    assert!(input_at < message_at);

    let states: Vec<SessionState> = lines
        .iter()
        .filter_map(|l| match l {
            Line::State(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    for pair in states.windows(2) {
        assert_ne!(pair[0], pair[1], "a state line without a change");
    }
    let ask = PermissionMode::Ask;
    for expected in [
        state(None, None, &[], true, ask),
        state(
            Some("conv-1"),
            Some("a1"),
            &[("c1", "edit_file")],
            false,
            ask,
        ),
        state(Some("conv-1"), Some("a2"), &[], false, ask),
        state(
            Some("conv-1"),
            Some("a2"),
            &[],
            false,
            PermissionMode::AutoEdit,
        ),
    ] {
        assert!(states.contains(&expected), "{expected:?} not in {states:?}");
    }
    assert_eq!(
        states.last(),
        Some(&state(None, None, &[], true, PermissionMode::AutoEdit))
    );
    assert_eq!(
        log.lines(),
        ["start edit_file a.txt", "end edit_file a.txt"]
    );
}

#[tokio::test]
async fn journal_failure_is_one_warning_and_the_turn_completes() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Ответ."))
        .expect_send(SseBuilder::answer("u2", "a2", "Ещё."))
        .always_budget(Ok(budget()));
    // SessionStarted and the first state line are written, then the disk is full.
    let sink = RecordingSink {
        fail_from: Some(2),
        ..RecordingSink::default()
    };
    let mut config = config();
    config.journal = Some(Box::new(sink.clone()));
    let mut h = Harness::start(
        script,
        naparnik_core::tool::ToolRegistry::new(),
        policy(PermissionMode::Ask),
        config,
    )
    .await;

    h.input("привет");
    let events = h.turn().await;
    let warnings: Vec<&Event> = events
        .iter()
        .filter(|e| matches!(e, Event::Warning { .. }))
        .collect();
    assert_eq!(warnings.len(), 1, "{events:?}");
    let Event::Warning { message } = warnings[0] else {
        unreachable!()
    };
    assert!(message.contains("журнал"), "{message}");
    assert!(message.contains("disk full"), "{message}");
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { last_message_uuid: Some(leaf), .. }) if leaf == "a1"),
        "{events:?}"
    );

    // The journal stays off: no more writes, no more warnings.
    let calls = sink.calls();
    h.input("ещё");
    let events = h.turn().await;
    assert!(
        !events.iter().any(|e| matches!(e, Event::Warning { .. })),
        "{events:?}"
    );
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    assert_eq!(sink.calls(), calls);
    assert_eq!(sink.lines().len(), 2);
    h.finish().await;
}

/// The last state line, once it equals `expected` (waits up to 5 s for the engine).
#[allow(clippy::panic)] // test helper: panicking fails the test
async fn wait_for_state(sink: &RecordingSink, expected: &SessionState) {
    for _ in 0..500 {
        let last = sink.lines().into_iter().rev().find_map(|l| match l {
            Line::State(s) => Some(s),
            _ => None,
        });
        if last.as_ref() == Some(expected) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!(
        "the last state never became {expected:?}: {:?}",
        sink.lines()
    );
}

/// One `read_file` round whose answer stream delivers `answer` and then hangs (the model
/// thinks); the state line must already be `expected`. The turn is then interrupted.
async fn state_while_the_model_thinks(answer: ScriptedStream, mut expected: SessionState) {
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
                    &[("c1", "read_file", r#"{"path":"a.txt"}"#)],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(answer.hang());
    let sink = RecordingSink::default();
    let mut config = config();
    config.journal = Some(Box::new(sink.clone()));
    let log = Log::default();
    let tools = registry(vec![FakeTool::new("read_file", Risk::ReadOnly, &log)]);
    let mut h = Harness::start(script, tools, policy(PermissionMode::Ask), config).await;

    h.input("читай");
    h.until(|e| matches!(e, Event::ToolCallFinished { .. }))
        .await;
    // The pending state was already written before the tool ran. Check it after headers.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while h.script.open_streams() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    wait_for_state(&sink, &expected).await;
    h.send(Op::Interrupt);
    assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
    if !expected.pending_calls.is_empty() {
        expected.pending_calls.clear();
        expected.unconfirmed_calls.push(UnconfirmedCall {
            id: "c1".into(),
            name: "read_file".into(),
            detail: Some("a.txt".into()),
            uncertain: false,
        });
    }
    wait_for_state(&sink, &expected).await;
    assert_eq!(h.sent().len(), 2, "no closing after the interrupt");
    h.finish().await;
}

#[tokio::test]
async fn before_the_first_event_results_stay_pending_until_interrupted() {
    state_while_the_model_thinks(
        ScriptedStream::new(Vec::<u8>::new()),
        state(
            Some("conv-1"),
            Some("a1"),
            &[("c1", "read_file")],
            false,
            PermissionMode::Ask,
        ),
    )
    .await;
}

#[tokio::test]
async fn the_state_is_saved_when_the_echo_moves_the_leaf() {
    state_while_the_model_thinks(
        ScriptedStream::sse(SseBuilder::new().tool_message(
            "t1",
            "a1",
            "c1",
            "read_file",
            "ok",
            None,
        )),
        state(Some("conv-1"), Some("t1"), &[], false, PermissionMode::Ask),
    )
    .await;
}
