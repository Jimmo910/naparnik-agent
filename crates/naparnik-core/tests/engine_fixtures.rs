//! Replays of the synthetic turns modelled on the service format: `typo_fix` (six streams, client
//! tools over an in-memory project) and `server_tool` (a server tool accepted automatically).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use common::{Files, Harness, budget, config, mem_tools, policy, result, tool_msg};
use naparnik_api::{OutgoingMessage, ToolStatus};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{CallStatus, Event, ToolKind};
use naparnik_testkit::fixtures::{server_tool, typo_fix};
use naparnik_testkit::{ScriptedBackend, ScriptedStream};
use serde_json::Value;

/// For every assistant message with calls in a stored conversation: the `role: tool` message the
/// client must have sent (the stored tool messages that follow it, in order).
fn expected_tool_messages(conversation: &Value) -> Vec<OutgoingMessage> {
    let messages = conversation["messages"].as_array().unwrap();
    let mut out = Vec::new();
    for (i, m) in messages.iter().enumerate() {
        let Some(calls) = m["content"]["tool_calls"].as_array() else {
            continue;
        };
        if m["role"] != "assistant" || calls.is_empty() {
            continue;
        }
        let results = messages[i + 1..i + 1 + calls.len()]
            .iter()
            .zip(calls)
            .map(|(stored, call)| {
                assert_eq!(stored["role"], "tool");
                assert_eq!(stored["content"]["tool_call_id"], call["id"]);
                assert_eq!(stored["content"]["status"], "ok");
                result(
                    call["id"].as_str().unwrap(),
                    ToolStatus::Ok,
                    stored["content"]["content"].as_str(),
                )
            })
            .collect();
        out.push(tool_msg(m["uuid"].as_str().unwrap(), results));
    }
    out
}

#[tokio::test]
async fn replay_typo_fix_with_in_memory_tools() {
    let files: Files = Arc::new(Mutex::new(BTreeMap::from([
        (
            "Cargo.toml".to_owned(),
            "[package]\nname = \"banner\"\nversion = \"0.2.0\"\nedition = \"2021\"\n".to_owned(),
        ),
        (
            "NOTES.md".to_owned(),
            "# banner\nShows a welcome line.\n".to_owned(),
        ),
        (
            "src/main.rs".to_owned(),
            "fn main() {\n    println!(\"Wellcome to teh demo!\");\n}\n".to_owned(),
        ),
    ])));
    let script = ScriptedBackend::new();
    script.expect_create("conv-1");
    for stream in typo_fix::STREAMS {
        script.expect_send(ScriptedStream::new(stream));
    }
    script.always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        mem_tools(&files),
        policy(PermissionMode::FullAuto),
        config(),
    )
    .await;

    h.input("Найди и исправь опечатки в проекте, проверь запуском.");
    let events = h.turn().await;

    assert_eq!(
        files.lock().unwrap()["src/main.rs"],
        "fn main() {\n    println!(\"Welcome to the demo!\");\n}\n"
    );
    let conversation = typo_fix::conversation();
    let mut expected = vec![h.user(
        None,
        "Найди и исправь опечатки в проекте, проверь запуском.",
    )];
    expected.extend(expected_tool_messages(&conversation));
    assert_eq!(expected.len(), 6);
    assert_eq!(h.sent(), expected);

    let last = conversation["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            last_message_uuid: last["uuid"].as_str().map(str::to_owned),
            denied_calls: 0,
            executed_calls: 7,
            stopped_by_user: false,
        })
    );
    let answer = events
        .iter()
        .rev()
        .filter_map(|e| match e {
            Event::AssistantMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .next()
        .unwrap();
    assert_eq!(answer, last["content"]["content"].as_str().unwrap());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Event::Usage { .. }))
            .count(),
        6
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequested { .. }))
    );
    h.finish().await;
}

const SERVER_CALL: &str = "chatcmpl-tool-0000000000000c08";
const SERVER_TOOL: &str = "mcp__syntax-checker__validate";
const CALL_MESSAGE: &str = "00000000-0000-4000-8000-000000000a12";
const RESULT_UUID: &str = "00000000-0000-4000-8000-000000000a13";
const ANSWER_UUID: &str = "00000000-0000-4000-8000-000000000a14";

#[tokio::test]
async fn replay_server_tool_with_auto_accept() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::new(server_tool::STREAMS[0]))
        .expect_send(ScriptedStream::new(server_tool::STREAMS[1]))
        .always_budget(Ok(budget()));
    // Default settings: the syntax checker is on the auto-accept list.
    let mut h = Harness::start(
        script,
        mem_tools(&Files::default()),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("Напиши функцию и проверь синтаксис.");
    let events = h.turn().await;

    assert_eq!(
        h.sent(),
        vec![
            h.user(None, "Напиши функцию и проверь синтаксис."),
            tool_msg(
                CALL_MESSAGE,
                vec![result(SERVER_CALL, ToolStatus::Accepted, None)]
            ),
        ]
    );
    // The display name and the code size with its first line (`server_tools`).
    assert!(
        events.contains(&Event::ToolCallStarted {
            call_id: SERVER_CALL.into(),
            name: SERVER_TOOL.into(),
            summary: "Проверка синтаксиса 1С: 3 строки: Функция Произведение(Множитель1, \
                  Множитель2) Экспорт"
                .into(),
            kind: ToolKind::Server
        })
    );
    // The server's result, summed up: the synthetic stream has no errors.
    assert!(events.contains(&Event::ServerToolResult {
        call_id: SERVER_CALL.into(),
        name: SERVER_TOOL.into(),
        status: CallStatus::Ok,
        summary: "ошибок нет".into(),
    }));
    assert!(events.contains(&Event::ToolCallFinished {
        call_id: SERVER_CALL.into(),
        status: CallStatus::Accepted,
        output_preview: String::new(),
        missing: false,
    }));
    assert!(events.contains(&Event::ServerToolProgress {
        name: SERVER_TOOL.into()
    }));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequested { .. }))
    );
    assert_eq!(
        events.last(),
        Some(&Event::TurnCompleted {
            last_message_uuid: Some(ANSWER_UUID.into()),
            denied_calls: 0,
            executed_calls: 1,
            stopped_by_user: false,
        })
    );
    h.finish().await;
}

/// The server's tool result (no echo for `accepted`) becomes the leaf: when the stream breaks
/// right after it, the next question hangs on it.
#[tokio::test]
async fn server_tool_result_is_the_leaf_when_the_stream_breaks_after_it() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::new(server_tool::STREAMS[0]))
        // Packets: progress, the tool result; then the connection breaks.
        .expect_send(ScriptedStream::new(server_tool::STREAMS[1]).cut_after(2))
        .expect_get_conversation(Ok(()))
        .expect_send(naparnik_testkit::SseBuilder::answer("u2", "a2", "Ок."))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        mem_tools(&Files::default()),
        policy(PermissionMode::Ask),
        config(),
    )
    .await;

    h.input("Напиши функцию и проверь синтаксис.");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::Error { .. })),
        "{events:?}"
    );
    h.input("Спасибо");
    h.turn().await;
    let sent = h.sent();
    assert_eq!(sent[0].parent_uuid, None);
    assert_eq!(sent[1].parent_uuid.as_deref(), Some(CALL_MESSAGE));
    assert_eq!(sent[2], h.user(Some(RESULT_UUID), "Спасибо"));
    h.finish().await;
}
