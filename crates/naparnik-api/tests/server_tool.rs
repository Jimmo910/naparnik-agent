//! Replays the synthetic `server_tool` turn (modelled on the service format): the model calls
//! `mcp__syntax-checker__validate`, the client answers `accepted`, the server runs it and the
//! model answers. The server sends NO echo for `accepted`: the finished tool packet of stream 2
//! is the server's result.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use naparnik_api::{
    MessageAssembler, OutgoingMessage, SseDecoder, StreamEvent, ToolContent, ToolStatus,
};
use naparnik_testkit::fixtures::server_tool::{STREAMS, conversation};
use serde_json::Value;

#[derive(Debug, PartialEq)]
enum Stored {
    User {
        uuid: String,
    },
    Tool {
        uuid: String,
        parent: Option<String>,
        call: Option<String>,
        status: Option<String>,
    },
    Assistant {
        uuid: String,
        parent: Option<String>,
        text: String,
        reasoning: String,
        calls: Vec<(String, String, String)>,
    },
}

fn expected() -> Vec<Stored> {
    let s = |v: &Value| v.as_str().map(str::to_owned);
    conversation()["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| match m["role"].as_str().unwrap() {
            "user" => Stored::User {
                uuid: s(&m["uuid"]).unwrap(),
            },
            "tool" => Stored::Tool {
                uuid: s(&m["uuid"]).unwrap(),
                parent: s(&m["parent_uuid"]),
                call: s(&m["content"]["tool_call_id"]),
                status: s(&m["content"]["status"]),
            },
            _ => Stored::Assistant {
                uuid: s(&m["uuid"]).unwrap(),
                parent: s(&m["parent_uuid"]),
                text: s(&m["content"]["content"]).unwrap_or_default(),
                reasoning: s(&m["content"]["reasoning_content"]).unwrap_or_default(),
                calls: m["content"]["tool_calls"]
                    .as_array()
                    .map(|cs| {
                        cs.iter()
                            .map(|c| {
                                (
                                    s(&c["id"]).unwrap(),
                                    s(&c["function"]["name"]).unwrap(),
                                    s(&c["function"]["arguments"]).unwrap(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
        })
        .collect()
}

fn decode(
    stream: &[u8],
    asm: &mut MessageAssembler,
    next_size: &mut dyn FnMut() -> usize,
) -> Vec<StreamEvent> {
    let mut decoder = SseDecoder::new();
    let mut packets = Vec::new();
    let mut rest = stream;
    while !rest.is_empty() {
        let n = next_size().clamp(1, rest.len());
        packets.extend(decoder.feed(&rest[..n]));
        rest = &rest[n..];
    }
    packets.extend(decoder.finish());
    packets
        .into_iter()
        .flat_map(|p| asm.feed(&p.unwrap()))
        .collect()
}

/// Both streams, each with the assembler built for the message that was sent before it.
fn replay(next_size: &mut dyn FnMut() -> usize) -> (Vec<StreamEvent>, Vec<StreamEvent>) {
    let first_msg = OutgoingMessage::user(None, "Напиши функцию", vec![]);
    let first = decode(
        STREAMS[0],
        &mut MessageAssembler::for_outgoing(&first_msg),
        next_size,
    );
    let call = first
        .iter()
        .find_map(|e| match e {
            StreamEvent::AssistantMessage(m) => Some(m.clone()),
            _ => None,
        })
        .unwrap();
    let accepted = OutgoingMessage::tool_results(
        call.uuid.clone(),
        vec![ToolContent {
            tool_call_id: call.tool_calls[0].id.clone(),
            status: ToolStatus::Accepted,
            content: None,
        }],
    );
    let mut asm = MessageAssembler::for_outgoing(&accepted);
    let second = decode(STREAMS[1], &mut asm, next_size);
    assert_eq!(asm.last_echo_uuid(), None, "no echo for `accepted`");
    (first, second)
}

#[allow(clippy::panic)] // test helper: panicking fails the test
fn stored(events: &[StreamEvent]) -> Vec<Stored> {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Echo {
                uuid,
                tool_call_id: None,
                ..
            } => Some(Stored::User { uuid: uuid.clone() }),
            StreamEvent::Echo { .. } => panic!("unexpected tool echo: {e:?}"),
            StreamEvent::ToolMessage {
                uuid,
                parent_uuid,
                tool_call_id,
                status,
                ..
            } => Some(Stored::Tool {
                uuid: uuid.clone(),
                parent: parent_uuid.clone(),
                call: tool_call_id.clone(),
                status: status.clone(),
            }),
            StreamEvent::AssistantMessage(m) => Some(Stored::Assistant {
                uuid: m.uuid.clone(),
                parent: m.parent_uuid.clone(),
                text: m.text.clone(),
                reasoning: m.reasoning.clone(),
                calls: m
                    .tool_calls
                    .iter()
                    .map(|c| (c.id.clone(), c.name.clone(), c.arguments.clone()))
                    .collect(),
            }),
            _ => None,
        })
        .collect()
}

fn check(mut next_size: impl FnMut() -> usize) {
    let (first, second) = replay(&mut next_size);
    assert!(second.iter().any(|e| matches!(e, StreamEvent::ServerToolProgress { name: Some(n), .. } if n == "mcp__syntax-checker__validate")));
    let all: Vec<StreamEvent> = first.into_iter().chain(second).collect();
    assert_eq!(stored(&all), expected());
}

#[test]
fn whole_streams_match_conversation() {
    check(|| usize::MAX);
}

#[test]
fn byte_by_byte_matches_conversation() {
    check(|| 1);
}

#[test]
fn random_chunks_match_conversation() {
    for seed in 1..=64u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        check(move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 97) as usize + 1
        });
    }
}

#[test]
fn final_text_and_finish_reasons() {
    let (first, second) = replay(&mut || 13);
    let msg = |events: &[StreamEvent]| {
        events
            .iter()
            .find_map(|e| match e {
                StreamEvent::AssistantMessage(m) => Some(m.clone()),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(
        msg(&first).finish_reason,
        Some(naparnik_api::FinishReason::ToolCalls)
    );
    let answer = msg(&second);
    assert_eq!(answer.finish_reason, Some(naparnik_api::FinishReason::Stop));
    assert!(answer.text.contains("Синтаксис проверен"));
    assert_eq!(answer.streamed_text, answer.text);
}

/// The synthetic `RenameChat` stream: the server's result carries `structured_content` (the new title)
/// next to the text; the event passes both on.
#[test]
fn rename_chat_result_carries_structured_content() {
    use naparnik_testkit::fixtures::server_tools::RENAME_CHAT;
    let first = decode(
        RENAME_CHAT[0],
        &mut MessageAssembler::for_outgoing(&OutgoingMessage::user(None, "x", vec![])),
        &mut || usize::MAX,
    );
    let call = first
        .iter()
        .find_map(|e| match e {
            StreamEvent::AssistantMessage(m) => Some(m.tool_calls[0].id.clone()),
            _ => None,
        })
        .unwrap();
    let accepted = OutgoingMessage::tool_results(
        "a",
        vec![ToolContent {
            tool_call_id: call,
            status: ToolStatus::Accepted,
            content: None,
        }],
    );
    let second = decode(
        RENAME_CHAT[1],
        &mut MessageAssembler::for_outgoing(&accepted),
        &mut || usize::MAX,
    );
    let (content, structured) = second
        .iter()
        .find_map(|e| match e {
            StreamEvent::ToolMessage {
                content,
                structured_content,
                ..
            } => Some((content.clone(), structured_content.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        content.as_deref(),
        Some("Диалог переименован: Черновик заголовка")
    );
    assert_eq!(
        structured.as_deref(),
        Some(r#"{"title":"Черновик заголовка"}"#)
    );
}
