//! A cut stream: the engine asks the service once for the conversation and takes the answer saved
//! there. It goes on from calls; an answer of text alone may be cut, so the turn still ends with the
//! error of the stream, and so it does without an answer.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{FakeTool, Harness, Log, budget, config, policy, registry, result, tool_msg};
use naparnik_api::{ApiError, ConversationMessage, ErrorKind, ToolStatus};
use naparnik_core::config::{PermissionMode, ServerToolsSettings};
use naparnik_core::engine::{EngineConfig, PreambleSource};
use naparnik_core::protocol::{CallStatus, Event, Op, Risk};
use naparnik_testkit::{BackendCall, ScriptedBackend, ScriptedStream, SseBuilder};
use serde_json::{Value, json};

const READ_A: &str = r#"{"path":"a.txt"}"#;
const READ_B: &str = r#"{"path":"b.txt"}"#;

fn saved(uuid: &str, parent: Option<&str>, role: &str, content: Value) -> ConversationMessage {
    ConversationMessage {
        uuid: uuid.to_owned(),
        parent_uuid: parent.map(str::to_owned),
        role: role.to_owned(),
        content,
        create_time: None,
    }
}

fn saved_question(text: &str) -> ConversationMessage {
    saved("u1", None, "user", json!(text))
}

fn saved_text(uuid: &str, parent: &str, text: &str) -> ConversationMessage {
    let content = json!({"content": text, "tool_calls": null});
    saved(uuid, Some(parent), "assistant", content)
}

fn saved_call(uuid: &str, parent: &str, call: (&str, &str, &str)) -> ConversationMessage {
    let (id, name, arguments) = call;
    let function = json!({"name": name, "arguments": arguments});
    let calls = json!([{"id": id, "type": "function", "function": function}]);
    let content = json!({"content": "", "tool_calls": calls});
    saved(uuid, Some(parent), "assistant", content)
}

fn saved_result(uuid: &str, parent: &str, call_id: &str, name: &str) -> ConversationMessage {
    let content = json!({"content": "r", "tool_call_id": call_id, "name": name, "status": "ok"});
    saved(uuid, Some(parent), "tool", content)
}

fn first_call(call: (&str, &str, &str)) -> SseBuilder {
    SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &[call], "tool_calls", None)
}

async fn start(script: ScriptedBackend, log: &Log, config: EngineConfig) -> Harness {
    script.always_budget(Ok(budget()));
    let tools = registry(vec![FakeTool::new("read_file", Risk::ReadOnly, log)]);
    Harness::start(script, tools, policy(PermissionMode::Ask), config).await
}

fn notices(events: &[Event]) -> usize {
    let is_notice = |e: &&Event| matches!(e, Event::Notice { .. });
    events.iter().filter(is_notice).count()
}

fn completed_at(events: &[Event], uuid: &str) -> bool {
    matches!(
        events.last(),
        Some(Event::TurnCompleted { last_message_uuid: Some(last), .. }) if last == uuid
    )
}

fn network_error(event: &Event) -> bool {
    matches!(event, Event::Error { kind, .. } if *kind == ErrorKind::Network)
}

/// The turn ended with the error of the stream, and right before it the user was told that the
/// answer may be cut.
fn perhaps_cut(events: &[Event]) -> bool {
    matches!(
        events,
        [.., Event::Notice { message }, end] if message.contains("неполным") && network_error(end)
    )
}

fn streamed(events: &[Event]) -> String {
    let delta = |e: &Event| match e {
        Event::TextDelta { text } => Some(text.clone()),
        _ => None,
    };
    events.iter().filter_map(delta).collect()
}

/// Cut before the echo (the message is known by its place and text), after the echo and in the
/// middle of the text, whose rest comes as a delta. Nothing tells whether the service has the whole
/// answer: it is shown and the next message goes under it, but the turn does not count as done.
#[tokio::test]
async fn a_saved_answer_is_shown_as_perhaps_cut() {
    for (packets, shown) in [(0, ""), (1, ""), (3, "Готово.")] {
        let script = ScriptedBackend::new();
        let answer = SseBuilder::answer("u1", "a1", "Готово.");
        script
            .expect_create("conv-1")
            .expect_send(ScriptedStream::sse(answer).cut_after(packets))
            .expect_saved(vec![
                saved_question("вопрос"),
                saved_text("a1", "u1", "Готово."),
            ])
            .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
        let mut h = start(script, &Log::default(), config()).await;
        h.input("вопрос");
        let events = h.turn().await;
        assert!(perhaps_cut(&events), "{events:?}");
        assert!(events.contains(&Event::AssistantMessage {
            uuid: "a1".into(),
            text: "Готово.".into(),
            tool_calls: Vec::new(),
            perhaps_cut: true,
        }));
        assert_eq!(streamed(&events), shown);
        assert_eq!(notices(&events), 1, "{events:?}");
        h.input("продолжай");
        assert!(completed_at(&h.turn().await, "a2"));
        let expected = [h.user(None, "вопрос"), h.user(Some("a1"), "продолжай")];
        assert_eq!(h.sent(), expected);
        h.finish().await;
    }
}

/// The answer itself arrived, only the end of the stream did not: nothing is shown twice.
#[tokio::test]
async fn an_answer_that_arrived_before_the_cut_is_not_repeated() {
    let script = ScriptedBackend::new();
    let answer = SseBuilder::answer("u1", "a1", "Готово.");
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::sse(answer).cut_after(4));
    let mut h = start(script, &Log::default(), config()).await;
    h.input("вопрос");
    let events = h.turn().await;
    assert!(completed_at(&events, "a1"), "{events:?}");
    let answers = events
        .iter()
        .filter(|e| matches!(e, Event::AssistantMessage { .. }));
    assert_eq!(answers.count(), 1, "{events:?}");
    assert_eq!(notices(&events), 0, "{events:?}");
    h.finish().await;
}

#[tokio::test]
async fn a_complete_call_before_a_cut_runs_without_a_lookup() {
    let script = ScriptedBackend::new();
    let call = first_call(("c1", "read_file", READ_A));
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::sse(call).cut_after(3))
        .expect_send(
            SseBuilder::new()
                .tool_message("t1", "a1", "c1", "read_file", "ok", None)
                .assistant_final("a2", "t1", "Готово.", &[], "stop", None),
        );
    let log = Log::default();
    let mut h = start(script, &log, config()).await;
    h.input("вопрос");
    assert!(completed_at(&h.turn().await, "a2"));
    assert_eq!(
        log.lines(),
        ["start read_file a.txt", "end read_file a.txt"]
    );
    h.finish().await;
}

/// The results were sent and the stream broke at once; the next answer, saved, calls a tool again.
#[tokio::test]
async fn a_saved_answer_to_tool_results_goes_on_with_its_calls() {
    let script = ScriptedBackend::new();
    let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "read_file", "ok", None);
    let last = SseBuilder::new()
        .tool_message("t2", "a2", "c2", "read_file", "ok", None)
        .assistant_start("a3", "t2")
        .assistant_final("a3", "t2", "Готово.", &[], "stop", None);
    script
        .expect_create("conv-1")
        .expect_send(first_call(("c1", "read_file", READ_A)))
        .expect_send(ScriptedStream::sse(echo).cut_after(0))
        .expect_saved(vec![
            saved_question("вопрос"),
            saved_call("a1", "u1", ("c1", "read_file", READ_A)),
            saved_result("t1", "a1", "c1", "read_file"),
            saved_call("a2", "t1", ("c2", "read_file", READ_B)),
        ])
        .expect_send(last);
    let log = Log::default();
    let mut h = start(script, &log, config()).await;
    h.input("вопрос");
    let events = h.turn().await;
    assert!(completed_at(&events, "a3"), "{events:?}");
    assert_eq!(
        log.lines(),
        [
            "start read_file a.txt",
            "end read_file a.txt",
            "start read_file b.txt",
            "end read_file b.txt"
        ]
    );
    let answered = |parent: &str, call: &str, text: &str| {
        tool_msg(parent, vec![result(call, ToolStatus::Ok, Some(text))])
    };
    assert_eq!(
        h.sent()[1..],
        [
            answered("a1", "c1", "read_file done a.txt"),
            answered("a2", "c2", "read_file done b.txt"),
        ]
    );
    h.finish().await;
}

/// The result of a server tool is taken together with the answer behind it.
#[tokio::test]
async fn a_saved_server_result_and_the_answer_after_it_are_taken() {
    let script = ScriptedBackend::new();
    let progress = SseBuilder::new().progress("s1", "srv");
    script
        .expect_create("conv-1")
        .expect_send(first_call(("s1", "srv", "{}")))
        .expect_send(ScriptedStream::sse(progress).cut_after(1))
        .expect_saved(vec![
            saved_question("вопрос"),
            saved_call("a1", "u1", ("s1", "srv", "{}")),
            saved_result("r1", "a1", "s1", "srv"),
            saved_text("a2", "r1", "Готово."),
        ]);
    let mut config = config();
    config.server_tools = ServerToolsSettings {
        auto_accept: vec!["srv".into()],
        max_auto_accept_in_row: 5,
        always_ask: false,
    };
    let mut h = start(script, &Log::default(), config).await;
    h.input("вопрос");
    let events = h.turn().await;
    assert!(perhaps_cut(&events), "{events:?}");
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::ServerToolResult { call_id, status: CallStatus::Ok, .. } if call_id == "s1"
        )),
        "{events:?}"
    );
    h.finish().await;
}

#[tokio::test]
async fn an_oversized_saved_conversation_is_reported_alongside_the_cut() {
    let script = ScriptedBackend::new();
    let cut = ScriptedStream::sse(SseBuilder::answer("u1", "a1", "Готово."));
    script
        .expect_create("conv-1")
        .expect_send(cut.cut_after(2))
        .expect_get_conversation(Err(ApiError::ConversationTooLarge));
    let mut h = start(script, &Log::default(), config()).await;
    h.input("вопрос");
    let events = h.turn().await;
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("диалог больше 64 МиБ"))));
    assert!(network_error(events.last().unwrap()));
    assert_eq!(h.sent().len(), 1);
    h.finish().await;
}

/// Nothing saved, or the request for it failed: the error of the stream, and the next message goes
/// under the last message known to be saved.
#[tokio::test]
async fn without_a_saved_answer_the_turn_ends_with_the_error_of_the_stream() {
    let refused = ApiError::Http {
        status: 500,
        error_type: Some("internal".into()),
        message: "сбой сервера".into(),
        retry_after: None,
    };
    let cases = [
        (0, Ok(Vec::new()), None),
        (0, Ok(vec![saved_question("раз")]), Some("u1")),
        (
            0,
            Ok(vec![saved_question("раз"), saved_text("a1", "u1", "")]),
            Some("u1"),
        ),
        (2, Ok(vec![saved_question("раз")]), Some("u1")),
        (2, Err(refused), Some("u1")),
        (
            2,
            Err(ApiError::Decode {
                message: "raw detail".into(),
            }),
            Some("u1"),
        ),
    ];
    for (packets, answer, parent) in cases {
        let found_question = answer.is_ok() && parent.is_some();
        let script = ScriptedBackend::new();
        let cut = ScriptedStream::sse(SseBuilder::answer("u1", "a1", "Готово."));
        script
            .expect_create("conv-1")
            .expect_send(cut.cut_after(packets));
        match answer {
            Ok(messages) => script.expect_saved(messages),
            Err(error) => script.expect_get_conversation(Err(error)),
        };
        script.expect_send(SseBuilder::answer("u2", "a2", "Ок."));
        let mut h = start(script, &Log::default(), config()).await;
        h.input("раз");
        let events = h.turn().await;
        assert!(
            matches!(
                events.last(),
                Some(Event::Error { kind: ErrorKind::Network, message, .. })
                    if message.contains("connection cut")
            ),
            "{events:?}"
        );
        assert_eq!(notices(&events), usize::from(found_question), "{events:?}");
        assert!(
            !events.iter().any(|e| matches!(e, Event::Warning { message }
            if message.contains("raw detail")))
        );
        if found_question {
            assert!(events.iter().any(|e| matches!(e, Event::Notice { message }
                if message.contains("сохранил сообщение") && message.contains("ответ"))));
        }
        h.input("два");
        let events = h.turn().await;
        assert!(completed_at(&events, "a2"), "{events:?}");
        assert_eq!(h.sent()[1], h.user(parent, "два"));
        h.finish().await;
    }
}

#[tokio::test]
async fn a_new_message_after_a_finished_call_still_needs_recovery() {
    let script = ScriptedBackend::new();
    let stream = first_call(("s1", "srv", "{}"))
        .tool_message("r1", "a1", "s1", "srv", "ok", None)
        .assistant_start("a2", "r1");
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::sse(stream).cut_after(5))
        .expect_saved(Vec::new());
    let mut h = start(script, &Log::default(), config()).await;
    h.input("проверь");
    assert!(h.turn().await.last().is_some_and(network_error));
    h.finish().await;
}

#[tokio::test]
async fn before_the_first_packet_the_environment_and_command_are_still_due() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::sse(SseBuilder::new()).cut_after(0))
        .expect_saved(Vec::new())
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."))
        .expect_send(SseBuilder::answer("u3", "a3", "Ок."))
        .always_budget(Ok(budget()));
    let mut config = config();
    config.preamble = PreambleSource::Text("ENV".to_owned());
    let tool = FakeTool::new("run_command", Risk::Execute, &Log::default());
    let mut h = Harness::start(
        script,
        registry(vec![tool]),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    h.send(Op::UserCommand {
        command: "echo demo".into(),
    });
    h.turn().await;
    h.input("раз");
    assert!(h.turn().await.last().is_some_and(network_error));
    h.input("раз");
    assert!(completed_at(&h.turn().await, "a2"));
    h.input("два");
    h.turn().await;
    let sent = h.sent();
    let naparnik_api::OutgoingContent::Text(text) = &sent[1].content else {
        panic!("expected user text");
    };
    assert!(text.contains("ENV") && text.contains("run_command done echo demo"));
    assert_eq!(sent[0], sent[1]);
    assert_eq!(sent[2], h.user(Some("a2"), "два"));
    h.finish().await;
}

#[tokio::test]
async fn a_cut_before_the_first_packet_keeps_only_unsaved_results_pending() {
    for stored in [false, true] {
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(first_call(("c1", "read_file", READ_A)))
            .expect_send(ScriptedStream::sse(SseBuilder::new()).cut_after(0));
        if stored {
            script.expect_saved(vec![saved_result("t1", "a1", "c1", "read_file")]);
        } else {
            let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "read_file", "ok", None);
            script.expect_saved(Vec::new()).expect_send(echo);
        }
        script.expect_send(SseBuilder::answer("u2", "a2", "Ок."));
        let log = Log::default();
        let mut h = start(script, &log, config()).await;
        h.input("читай");
        assert!(h.turn().await.last().is_some_and(network_error));
        h.input("дальше");
        assert!(completed_at(&h.turn().await, "a2"));
        let sent = h.sent();
        if !stored {
            let done = result("c1", ToolStatus::Ok, Some("read_file done a.txt"));
            assert_eq!(sent[2], tool_msg("a1", vec![done]).without_generation());
        }
        assert_eq!(sent.last(), Some(&h.user(Some("t1"), "дальше")));
        assert_eq!(log.lines().len(), 2);
        h.finish().await;
    }
}

#[tokio::test]
async fn interrupting_a_lookup_after_a_cut_closes_with_the_real_result() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(first_call(("c1", "read_file", READ_A)))
        .expect_send(ScriptedStream::sse(SseBuilder::new()).cut_after(0))
        .expect_get_that_hangs()
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "read_file", "ok", None))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let log = Log::default();
    let mut h = start(script, &log, config()).await;
    h.input("читай");
    let looking = async {
        while !matches!(
            h.script.calls().last(),
            Some(BackendCall::GetConversation { .. })
        ) {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), looking)
        .await
        .unwrap();
    h.send(Op::Interrupt);
    assert_eq!(h.turn().await.last(), Some(&Event::TurnInterrupted));
    let done = result("c1", ToolStatus::Ok, Some("read_file done a.txt"));
    assert_eq!(h.sent()[2], tool_msg("a1", vec![done]).without_generation());
    h.input("дальше");
    assert!(completed_at(&h.turn().await, "a2"));
    assert_eq!(h.sent()[3], h.user(Some("t1"), "дальше"));
    assert_eq!(log.lines().len(), 2);
    h.finish().await;
}

#[tokio::test]
async fn a_first_error_packet_keeps_the_result_for_the_next_input() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(first_call(("c1", "read_file", READ_A)))
        .expect_send(SseBuilder::new().error("internal", "failed"))
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "read_file", "ok", None))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let log = Log::default();
    let mut h = start(script, &log, config()).await;
    h.input("читай");
    assert!(matches!(
        h.turn().await.last(),
        Some(Event::Error {
            kind: ErrorKind::Server,
            ..
        })
    ));
    h.input("дальше");
    assert!(completed_at(&h.turn().await, "a2"));
    let sent = h.sent();
    assert_eq!(sent[2], sent[1].clone().without_generation());
    assert_eq!(sent[3], h.user(Some("t1"), "дальше"));
    assert_eq!(log.lines().len(), 2);
    h.finish().await;
}

fn cut_batch(received: usize, both_saved: bool) -> ScriptedBackend {
    let script = ScriptedBackend::new();
    let calls = [("c1", "read_file", READ_A), ("c2", "read_file", READ_B)];
    let request = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &calls, "tool_calls", None);
    let echo = SseBuilder::new().tool_message("t1", "a1", "c1", "read_file", "ok", None);
    let mut saved = vec![saved_result("t1", "a1", "c1", "read_file")];
    if both_saved {
        saved.push(saved_result("t2", "t1", "c2", "read_file"));
    }
    script
        .expect_create("conv-1")
        .expect_send(request)
        .expect_send(ScriptedStream::sse(echo).cut_after(received))
        .expect_saved(saved)
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    script
}

#[tokio::test]
async fn an_error_echo_confirms_the_call_unless_ignored_even_if_the_status_changed() {
    for (id, status, confirmed) in [
        ("c1", "ok", true),
        ("c1", "ignored", false),
        ("other", "error", false),
    ] {
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(first_call(("c1", "read_file", READ_A)))
            .expect_send(
                SseBuilder::new()
                    .tool_message("t1", "a1", id, "read_file", status, None)
                    .assistant_start("a2", "t1")
                    .assistant_final("a2", "t1", "Нет файла.", &[], "stop", None),
            )
            .expect_send(SseBuilder::answer("u2", "a3", "Ок."))
            .always_budget(Ok(budget()));
        let tools = common::mem_tools(&common::Files::default());
        let mut h = Harness::start(script, tools, policy(PermissionMode::Ask), config()).await;
        h.input("читай");
        let events = h.turn().await;
        assert!(completed_at(&events, "a2"), "{events:?}");
        let failed = result("c1", ToolStatus::Error, Some("no such file"));
        assert_eq!(h.sent()[1], tool_msg("a1", vec![failed]));
        let warned = events.iter().any(|e| matches!(e, Event::Warning { .. }));
        assert_eq!(warned, !confirmed, "{events:?}");
        h.input("дальше");
        assert!(completed_at(&h.turn().await, "a3"));
        let sent = h.sent();
        assert_eq!(sent.len(), 3);
        if confirmed {
            assert_eq!(sent[2], h.user(Some("a2"), "дальше"));
        } else {
            let naparnik_api::OutgoingContent::Text(text) = &sent[2].content else {
                panic!("expected the question");
            };
            assert!(text.contains("read_file") && text.contains("c1"));
        }
        h.finish().await;
    }
}

#[tokio::test]
async fn one_echo_does_not_confirm_the_rest_of_the_batch() {
    for received in [0, 1] {
        let log = Log::default();
        let mut h = start(cut_batch(received, false), &log, config()).await;
        h.input("читай");
        let events = h.turn().await;
        assert!(events.last().is_some_and(network_error));
        assert!(
            events.iter().any(|e| matches!(e, Event::Warning { message }
            if message.contains("read_file") && message.contains("c2") && !message.contains("c1")))
        );
        h.input("дальше");
        assert!(completed_at(&h.turn().await, "a2"));
        let sent = h.sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2].parent_uuid.as_deref(), Some("t1"));
        let naparnik_api::OutgoingContent::Text(text) = &sent[2].content else {
            panic!("expected the question");
        };
        assert!(text.contains("read_file") && text.contains("b.txt") && text.contains("c2"));
        assert!(!text.contains("c1") && !text.contains("a.txt"));
        assert_eq!(log.lines().len(), 4);
        h.finish().await;
    }
}

#[tokio::test]
async fn a_saved_second_result_after_a_streamed_echo_confirms_the_whole_batch() {
    let mut h = start(cut_batch(1, true), &Log::default(), config()).await;
    h.input("читай");
    let events = h.turn().await;
    assert!(events.last().is_some_and(network_error));
    assert!(!events.iter().any(|e| matches!(e, Event::Warning { .. })));
    h.input("дальше");
    assert!(completed_at(&h.turn().await, "a2"));
    assert_eq!(h.sent()[2], h.user(Some("t2"), "дальше"));
    h.finish().await;
}

#[tokio::test]
async fn stopping_before_the_first_packet_keeps_user_context_but_never_recloses_results() {
    for tools in [false, true] {
        let script = ScriptedBackend::new();
        script.expect_create("conv-1");
        if tools {
            script.expect_send(first_call(("c1", "read_file", READ_A)));
        }
        script
            .expect_send(ScriptedStream::new(Vec::<u8>::new()).hang())
            .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
        let mut config = config();
        config.preamble = PreambleSource::Text("ENV".into());
        let mut h = start(script, &Log::default(), config).await;
        h.input("читай");
        let wait = async {
            while h.sent().len() <= usize::from(tools) || h.script.open_streams() == 0 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), wait)
            .await
            .unwrap();
        h.send(Op::Interrupt);
        let events = h.turn().await;
        assert_eq!(events.last(), Some(&Event::TurnInterrupted));
        h.input("дальше");
        assert!(completed_at(&h.turn().await, "a2"));
        let sent = h.sent();
        if tools {
            assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
                if message.contains("read_file") && message.contains("c1"))));
            assert_eq!(sent.len(), 3);
            assert_eq!(sent[2].parent_uuid.as_deref(), Some("a1"));
            let naparnik_api::OutgoingContent::Text(text) = &sent[2].content else {
                panic!("expected the question");
            };
            assert!(text.contains("read_file") && text.contains("c1") && text.ends_with("дальше"));
        } else {
            assert_eq!(sent[1], h.user(None, "ENV\n\nдальше"));
        }
        h.finish().await;
    }
}

fn gone() -> ApiError {
    ApiError::Http {
        status: 404,
        error_type: Some("resource_not_found".into()),
        message: "Conversation not found".into(),
        retry_after: None,
    }
}

/// The conversation is gone while the engine looks for the answer: the turn ends with the error of
/// the stream. The 404 to the next message replaces the conversation without a question about the
/// old one, and a cut in the new conversation is looked up there.
#[tokio::test]
async fn a_gone_conversation_is_not_a_cut_and_a_cut_in_the_new_one_is_recovered() {
    let script = ScriptedBackend::new();
    let cut = |user: &str, assistant: &str| {
        ScriptedStream::sse(SseBuilder::answer(user, assistant, "Готово.")).cut_after(1)
    };
    script
        .expect_create("conv-1")
        .expect_send(cut("u1", "a1"))
        .expect_get_conversation(Err(gone()))
        .expect_send_err(gone())
        .expect_create("conv-2")
        .expect_send(cut("u2", "a2"))
        .expect_saved(vec![
            saved("u2", None, "user", json!("два")),
            saved_text("a2", "u2", "Готово."),
        ]);
    let mut h = start(script, &Log::default(), config()).await;
    h.input("раз");
    let events = h.turn().await;
    assert!(events.last().is_some_and(network_error), "{events:?}");
    assert_eq!(notices(&events), 0, "{events:?}");

    h.input("два");
    let events = h.turn().await;
    assert!(perhaps_cut(&events), "{events:?}");
    assert_eq!(notices(&events), 1, "{events:?}");
    let asked: Vec<String> = h
        .script
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            BackendCall::GetConversation { conversation } => Some(conversation),
            _ => None,
        })
        .collect();
    assert_eq!(asked, ["conv-1", "conv-2"]);
    h.finish().await;
}

#[tokio::test]
async fn an_interrupted_turn_does_not_ask_for_the_conversation() {
    let script = ScriptedBackend::new();
    let begun = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Думаю");
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::sse(begun).hang());
    let mut h = start(script, &Log::default(), config()).await;
    h.input("вопрос");
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");
    let asked = |c: &BackendCall| matches!(c, BackendCall::GetConversation { .. });
    assert!(!h.script.calls().iter().any(asked));
    h.finish().await;
}
