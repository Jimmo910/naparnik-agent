//! Replays the six synthetic streams of the `typo_fix` turn (modelled on the service format)
//! through `SseDecoder` + `MessageAssembler` and checks the result against the stored
//! conversation (`GET /conversations/{uuid}` after it).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use naparnik_api::{AssistantMessage, FinishReason, MessageAssembler, SseDecoder, StreamEvent};
use serde_json::Value;

const STREAMS: [&[u8]; 6] = [
    include_bytes!("fixtures/typo_fix/sse_01.txt"),
    include_bytes!("fixtures/typo_fix/sse_02.txt"),
    include_bytes!("fixtures/typo_fix/sse_03.txt"),
    include_bytes!("fixtures/typo_fix/sse_04.txt"),
    include_bytes!("fixtures/typo_fix/sse_05.txt"),
    include_bytes!("fixtures/typo_fix/sse_06.txt"),
];
const CONVERSATION: &str = include_str!("fixtures/typo_fix/conversation.json");

/// Deterministic xorshift, enough for chunk sizes.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Decodes one stream cut into pieces of the given sizes (the last piece takes the rest).
fn decode(stream: &[u8], mut next_size: impl FnMut() -> usize) -> Vec<StreamEvent> {
    let mut decoder = SseDecoder::new();
    let mut asm = MessageAssembler::new();
    let mut events = Vec::new();
    let mut rest = stream;
    let mut packets = Vec::new();
    while !rest.is_empty() {
        let n = next_size().clamp(1, rest.len());
        packets.extend(decoder.feed(&rest[..n]));
        rest = &rest[n..];
    }
    packets.extend(decoder.finish());
    for p in packets {
        events.extend(asm.feed(&p.expect("fixture packet decodes")));
    }
    assert_eq!(asm.unfinished_message(), None);
    events
}

#[derive(Debug, PartialEq)]
enum Stored {
    Echo {
        uuid: String,
        parent: Option<String>,
        tool_call_id: Option<String>,
    },
    Assistant {
        uuid: String,
        parent: Option<String>,
        text: String,
        reasoning: String,
        calls: Vec<(String, String, String)>,
    },
}

#[allow(clippy::panic)] // test helper: panicking fails the test
fn expected() -> Vec<Stored> {
    let conv: Value = serde_json::from_str(CONVERSATION).unwrap();
    let s = |v: &Value| v.as_str().map(str::to_owned);
    conv["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| match m["role"].as_str().unwrap() {
            "user" => Stored::Echo {
                uuid: s(&m["uuid"]).unwrap(),
                parent: s(&m["parent_uuid"]),
                tool_call_id: None,
            },
            "tool" => Stored::Echo {
                uuid: s(&m["uuid"]).unwrap(),
                parent: s(&m["parent_uuid"]),
                tool_call_id: s(&m["content"]["tool_call_id"]),
            },
            "assistant" => Stored::Assistant {
                uuid: s(&m["uuid"]).unwrap(),
                parent: s(&m["parent_uuid"]),
                text: s(&m["content"]["content"]).unwrap_or_default(),
                reasoning: s(&m["content"]["reasoning_content"]).unwrap_or_default(),
                calls: m["content"]["tool_calls"]
                    .as_array()
                    .map(|calls| {
                        calls
                            .iter()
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
            other => panic!("unexpected role {other}"),
        })
        .collect()
}

fn stored(events: &[StreamEvent]) -> Vec<Stored> {
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Echo {
                uuid,
                parent_uuid,
                tool_call_id,
                ..
            } => Some(Stored::Echo {
                uuid: uuid.clone(),
                parent: parent_uuid.clone(),
                tool_call_id: tool_call_id.clone(),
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

fn all_events(mut next_size: impl FnMut() -> usize) -> Vec<Vec<StreamEvent>> {
    STREAMS.iter().map(|s| decode(s, &mut next_size)).collect()
}

#[test]
fn whole_streams_match_conversation() {
    let events: Vec<StreamEvent> = all_events(|| usize::MAX).concat();
    assert_eq!(stored(&events), expected());
}

#[test]
fn byte_by_byte_matches_conversation() {
    let events: Vec<StreamEvent> = all_events(|| 1).concat();
    assert_eq!(stored(&events), expected());
}

#[test]
fn random_chunks_match_conversation() {
    for seed in 1..=64u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let max = [3u64, 17, 64, 300][(seed % 4) as usize];
        let events: Vec<StreamEvent> = all_events(|| (rng.next() % max) as usize + 1).concat();
        assert_eq!(stored(&events), expected(), "seed {seed}");
    }
}

#[test]
fn tool_calls_and_finish_reasons() {
    let per_stream = all_events(|| 7);
    let messages: Vec<&AssistantMessage> = per_stream
        .iter()
        .map(|events| {
            let ms: Vec<&AssistantMessage> = events
                .iter()
                .filter_map(|e| match e {
                    StreamEvent::AssistantMessage(m) => Some(m),
                    _ => None,
                })
                .collect();
            assert_eq!(ms.len(), 1, "one assistant message per stream");
            ms[0]
        })
        .collect();
    let names: Vec<&str> = messages
        .iter()
        .flat_map(|m| m.tool_calls.iter().map(|c| c.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            "list_dir",
            "list_dir",
            "read_file",
            "read_file",
            "read_file",
            "edit_file",
            "run_command"
        ]
    );
    let reasons: Vec<_> = messages.iter().map(|m| m.finish_reason.clone()).collect();
    assert_eq!(reasons[..5], vec![Some(FinishReason::ToolCalls); 5][..]);
    assert_eq!(reasons[5], Some(FinishReason::Stop));
    assert_eq!(
        messages[3].tool_calls[0].arguments,
        r#"{"path": "src/main.rs", "old_string": "    println!(\"Wellcome to teh demo!\");", "new_string": "    println!(\"Welcome to the demo!\");"}"#
    );
    assert!(messages[5].text.starts_with("Готово.\n\n**Найдено:**"));
    assert!(messages[5].tool_calls.is_empty());
    let usage = messages[0].usage.as_ref().unwrap();
    assert_eq!(
        (usage.prompt_tokens, usage.cached_tokens, usage.total_tokens),
        (Some(4971), Some(1728), Some(5022))
    );
    assert_eq!(messages[0].max_context_length, Some(384000));

    // The first echo of each next stream answers the previous assistant message.
    for k in 1..per_stream.len() {
        let first_echo_parent = per_stream[k].iter().find_map(|e| match e {
            StreamEvent::Echo { parent_uuid, .. } => parent_uuid.clone(),
            _ => None,
        });
        assert_eq!(
            first_echo_parent.as_deref(),
            Some(messages[k - 1].uuid.as_str())
        );
    }
}

/// What a live view shows (deltas, including the last one inside the final packet) adds up to the
/// final message.
#[test]
fn live_deltas_add_up_to_final_messages() {
    for events in all_events(|| 5) {
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut calls: BTreeMap<u32, (Option<String>, Option<String>, String)> = BTreeMap::new();
        for e in &events {
            match e {
                StreamEvent::TextDelta { text: t, .. } => text.push_str(t),
                StreamEvent::ReasoningDelta { text: t, .. } => reasoning.push_str(t),
                StreamEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments,
                    ..
                } => {
                    let slot = calls.entry(*index).or_default();
                    if id.is_some() {
                        slot.0 = id.clone();
                    }
                    if name.is_some() {
                        slot.1 = name.clone();
                    }
                    slot.2.push_str(arguments);
                }
                StreamEvent::AssistantMessage(m) => {
                    assert_eq!(text, m.text, "{}", m.uuid);
                    assert_eq!(m.streamed_text, m.text);
                    assert_eq!(reasoning, m.reasoning, "{}", m.uuid);
                    let live: Vec<(String, String, String)> = calls
                        .values()
                        .map(|(id, name, args)| {
                            (id.clone().unwrap(), name.clone().unwrap(), args.clone())
                        })
                        .collect();
                    let fin: Vec<(String, String, String)> = m
                        .tool_calls
                        .iter()
                        .map(|c| (c.id.clone(), c.name.clone(), c.arguments.clone()))
                        .collect();
                    assert_eq!(live, fin, "{}", m.uuid);
                }
                _ => {}
            }
        }
    }
}
