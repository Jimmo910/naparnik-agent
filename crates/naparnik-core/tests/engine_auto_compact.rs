//! Auto-compaction: between turns at `compact.auto_threshold`, inside a turn at 0.92 before
//! each round of calls; the leaf stays, the preamble (with the plan) is sent again, and files
//! must be read again before editing.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use common::{FakeTool, Harness, Log, ROOT, budget, config, policy, registry, result, tool_msg};
use naparnik_api::{ApiError, CompactStatus, ErrorKind, TimeoutKind, ToolStatus};
use naparnik_core::config::{CompactSettings, PermissionMode, Ratio};
use naparnik_core::engine::{EngineConfig, PreambleSource};
use naparnik_core::protocol::{Event, Op, PlanItem, PlanStatus, Risk};
use naparnik_core::tool::{
    LineEnding, ReadRecord, ReadTracker, TextEncoding, Tool, ToolContext, ToolOutput, ToolRegistry,
    ToolSpec,
};
use naparnik_testkit::{BackendCall, ScriptedBackend, ScriptedStream, SseBuilder};
use serde_json::{Value, json};

const ENV: &str = "<naparnik_env>env</naparnik_env>";
const MAX: u64 = 1000;

/// An assistant message under `parent` with `calls` and `total_tokens` of a 1000-token context.
fn reply(parent: &str, uuid: &str, calls: &[(&str, &str, &str)], total: u64) -> SseBuilder {
    let tool_calls: Value = if calls.is_empty() {
        Value::Null
    } else {
        calls
            .iter()
            .map(|(id, name, args)| {
                json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})
            })
            .collect()
    };
    let finish = if calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    SseBuilder::new()
        .assistant_start(uuid, parent)
        .packet(&json!({
            "uuid": uuid, "parent_uuid": parent, "role": "assistant", "type": "chat_assistant",
            "content": {"content": "", "reasoning_content": null, "tool_calls": tool_calls},
            "content_delta": {"content": null, "reasoning_content": null, "tool_calls": null},
            "finished": true,
            "details": {"finish_reason": finish, "max_context_length": MAX},
            "usage": {"prompt_tokens": total, "completion_tokens": 0, "total_tokens": total},
            "diagnostics": null
        }))
}

/// The answer to a user message: its echo `user` under `parent`, then the reply.
fn answer(
    parent: Option<&str>,
    user: &str,
    uuid: &str,
    calls: &[(&str, &str, &str)],
    total: u64,
) -> SseBuilder {
    let reply = reply(user, uuid, calls, total);
    let mut b = SseBuilder::new().user_echo(user, parent);
    b = b.raw(&reply.build());
    b
}

/// The answer to tool results: one echo `tool` per call under `parent`, then the reply.
fn after(
    parent: &str,
    results: &[(&str, &str, &str)],
    uuid: &str,
    calls: &[(&str, &str, &str)],
    total: u64,
) -> SseBuilder {
    let mut b = SseBuilder::new();
    let mut last = parent.to_owned();
    for (echo, call, name) in results {
        b = b.tool_message(echo, &last, call, name, "ok", None);
        last = (*echo).to_owned();
    }
    b.raw(&reply(&last, uuid, calls, total).build())
}

fn compact_config(auto: bool) -> EngineConfig {
    let mut config = config();
    config.preamble = PreambleSource::Text(ENV.to_owned());
    config.compact = CompactSettings {
        auto,
        auto_threshold: Ratio::new(0.80).unwrap(),
    };
    config
}

fn compact_call() -> BackendCall {
    BackendCall::Compact {
        conversation: "conv-1".into(),
        instruction: String::new(),
    }
}

fn kinds(calls: &[BackendCall]) -> Vec<&'static str> {
    calls
        .iter()
        .filter_map(|c| match c {
            BackendCall::Send { .. } => Some("send"),
            BackendCall::Compact { .. } => Some("compact"),
            _ => None,
        })
        .collect()
}

async fn two_turns(total: u64, auto: bool, compacts: bool) -> Harness {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(answer(None, "u1", "a1", &[], total));
    if compacts {
        script.expect_compact(Ok(CompactStatus::Finished));
    }
    script
        .expect_send(answer(Some("a1"), "u2", "a2", &[], 10))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        ToolRegistry::new(),
        policy(PermissionMode::Ask),
        compact_config(auto),
    )
    .await;
    h.input("раз");
    let events = h.turn().await;
    assert!(!events.iter().any(|e| matches!(e, Event::Compacted { .. })));
    h.input("два");
    let events = h.turn().await;
    assert_eq!(
        events.contains(&Event::Compacted {
            status: "compact_finished".into()
        }),
        compacts,
        "{events:?}"
    );
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    h
}

#[tokio::test]
async fn between_turns_the_threshold_compacts_before_the_next_input() {
    let h = two_turns(800, true, true).await;
    assert_eq!(kinds(&h.script.calls()), ["send", "compact", "send"]);
    assert!(h.script.calls().contains(&compact_call()));
    // The old leaf stays the parent; the environment is sent again.
    assert_eq!(h.sent()[1], h.user(Some("a1"), &format!("{ENV}\n\nдва")));
    h.finish().await;
}

#[tokio::test]
async fn a_refused_compaction_between_turns_stops_before_sending_the_question() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(answer(None, "u1", "a1", &[], 800))
        .expect_compact(Err(ApiError::Http {
            status: 403,
            error_type: Some("access_denied".into()),
            message: "refused".into(),
            retry_after: None,
        }))
        .expect_send(answer(Some("a1"), "u2", "a2", &[], 10))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        ToolRegistry::new(),
        policy(PermissionMode::Ask),
        compact_config(true),
    )
    .await;
    h.input("раз");
    h.turn().await;
    h.input("два");
    assert!(matches!(
        h.turn().await.last(),
        Some(Event::Error {
            kind: ErrorKind::AccessDenied,
            ..
        })
    ));
    assert_eq!(kinds(&h.script.calls()), ["send", "compact"]);
    h.input("три");
    assert!(matches!(
        h.turn().await.last(),
        Some(Event::TurnCompleted { .. })
    ));
    assert_eq!(h.sent()[1], h.user(Some("a1"), "три"));
    h.finish().await;
}

#[tokio::test]
async fn below_the_threshold_nothing_is_compacted() {
    let h = two_turns(799, true, false).await;
    assert_eq!(kinds(&h.script.calls()), ["send", "send"]);
    assert_eq!(h.sent()[1], h.user(Some("a1"), "два"));
    h.finish().await;
}

#[tokio::test]
async fn auto_false_disables_compaction() {
    let h = two_turns(990, false, false).await;
    assert_eq!(kinds(&h.script.calls()), ["send", "send"]);
    assert_eq!(h.sent()[1], h.user(Some("a1"), "два"));
    h.finish().await;
}

#[tokio::test]
async fn inside_a_turn_092_compacts_before_the_next_round() {
    let script = ScriptedBackend::new();
    let log = Log::default();
    script
        .expect_create("conv-1")
        // 0.85 is over the between-turns threshold but under the in-turn one.
        .expect_send(answer(
            None,
            "u1",
            "a1",
            &[("c1", "read_file", r#"{"path":"a"}"#)],
            850,
        ))
        .expect_send(after(
            "a1",
            &[("t1", "c1", "read_file")],
            "a2",
            &[("c2", "read_file", r#"{"path":"b"}"#)],
            930,
        ))
        .expect_compact(Ok(CompactStatus::Finished))
        .expect_send(after("a2", &[("t2", "c2", "read_file")], "a3", &[], 100))
        .expect_send(answer(Some("a3"), "u2", "a4", &[], 110))
        .always_budget(Ok(budget()));
    let tools = registry(vec![FakeTool::new("read_file", Risk::ReadOnly, &log)]);
    let mut h = Harness::start(
        script,
        tools,
        policy(PermissionMode::Ask),
        compact_config(true),
    )
    .await;

    h.input("читай");
    let events = h.turn().await;
    assert!(events.contains(&Event::Compacted {
        status: "compact_finished".into()
    }));
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { last_message_uuid: Some(l), .. }) if l == "a3")
    );
    assert_eq!(
        kinds(&h.script.calls()),
        ["send", "send", "compact", "send"]
    );
    let sent = h.sent();
    assert_eq!(
        sent[1],
        tool_msg(
            "a1",
            vec![result("c1", ToolStatus::Ok, Some("read_file done a"))]
        )
    );
    assert_eq!(
        sent[2],
        tool_msg(
            "a2",
            vec![result("c2", ToolStatus::Ok, Some("read_file done b"))]
        )
    );
    assert_eq!(
        log.lines(),
        [
            "start read_file a",
            "end read_file a",
            "start read_file b",
            "end read_file b"
        ]
    );

    // The next input carries the environment again, under the leaf of the turn.
    h.input("дальше");
    h.turn().await;
    assert_eq!(h.sent()[3], h.user(Some("a3"), &format!("{ENV}\n\nдальше")));
    h.finish().await;
}

#[tokio::test]
async fn an_explicit_compaction_refusal_stops_before_the_next_tool() {
    for (status, code, expected) in [
        (401, "invalid_token", ErrorKind::Unauthorized),
        (402, "budget_exceeded", ErrorKind::BudgetExceeded),
        (402, "no_active_tariff", ErrorKind::NoActiveTariff),
        (403, "access_denied", ErrorKind::AccessDenied),
    ] {
        let script = ScriptedBackend::new();
        script
            .expect_create("conv-1")
            .expect_send(answer(
                None,
                "u1",
                "a1",
                &[("c1", "read_file", r#"{"path":"a"}"#)],
                100,
            ))
            .expect_send(after(
                "a1",
                &[("t1", "c1", "read_file")],
                "a2",
                &[("c2", "read_file", r#"{"path":"b"}"#)],
                950,
            ))
            .expect_compact(Err(ApiError::Http {
                status,
                error_type: Some(code.into()),
                message: "refused".into(),
                retry_after: None,
            }));
        let log = Log::default();
        let tools = registry(vec![FakeTool::new("read_file", Risk::ReadOnly, &log)]);
        let mut h = Harness::start(
            script,
            tools,
            policy(PermissionMode::Ask),
            compact_config(true),
        )
        .await;
        h.input("читай");
        let events = h.turn().await;
        assert!(matches!(events.last(), Some(Event::Error { kind, .. }) if *kind == expected));
        assert_eq!(log.lines(), ["start read_file a", "end read_file a"]);
        assert_eq!(kinds(&h.script.calls()), ["send", "send", "compact"]);
        h.finish().await;
    }
}

/// `update_plan`, `read_file` and `edit_file` sharing the session's read tracker the way the
/// real tools do: `edit_file` refuses a file that is not in the tracker.
struct TrackedTool(&'static str);

fn path_arg(args: &Value) -> String {
    args.get("path")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

#[async_trait]
impl Tool for TrackedTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.0.to_owned(),
            description: self.0.to_owned(),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        if self.0 == "edit_file" {
            Risk::Edit
        } else {
            Risk::ReadOnly
        }
    }

    fn summary(&self, args: &Value, _: &ToolContext) -> String {
        path_arg(args)
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let path = Path::new(ROOT).join(path_arg(&args));
        match self.0 {
            "update_plan" => {
                ctx.emit(Event::PlanUpdated {
                    explanation: Some("чиню опечатку".into()),
                    items: vec![
                        PlanItem {
                            step: "найти".into(),
                            status: PlanStatus::Completed,
                        },
                        PlanItem {
                            step: "исправить".into(),
                            status: PlanStatus::InProgress,
                        },
                    ],
                });
                ToolOutput::ok("план обновлён")
            }
            "read_file" => {
                ctx.read_tracker.record(
                    &path,
                    ReadRecord {
                        mtime: None,
                        len: 1,
                        sha256: ReadRecord::digest(b"x"),
                        encoding: TextEncoding::Utf8,
                        bom: false,
                        line_ending: LineEnding::Lf,
                    },
                );
                ToolOutput::ok("текст")
            }
            _ => match ctx.read_tracker.get(&path) {
                Some(_) => ToolOutput::ok("исправлено"),
                None => ToolOutput::error("файл не прочитан в этом сеансе: сначала read_file"),
            },
        }
    }
}

fn tracked_tools() -> ToolRegistry {
    let mut r = ToolRegistry::new();
    for name in ["update_plan", "read_file", "edit_file"] {
        r.register(Arc::new(TrackedTool(name))).unwrap();
    }
    r
}

const FILE_ARGS: &str = r#"{"path":"a.txt"}"#;

fn too_large() -> ApiError {
    ApiError::Http {
        status: 413,
        error_type: None,
        message: "too large".into(),
        retry_after: None,
    }
}

async fn prepare_read() -> (Harness, Arc<ReadTracker>) {
    prepare_read_with_id("c1").await
}

async fn prepare_read_with_id(id: &str) -> (Harness, Arc<ReadTracker>) {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(answer(
            None,
            "u1",
            "a1",
            &[(id, "read_file", FILE_ARGS)],
            100,
        ))
        .always_budget(Ok(budget()));
    let config = compact_config(false);
    let tracker = Arc::clone(&config.read_tracker);
    let h = Harness::start(
        script,
        tracked_tools(),
        policy(PermissionMode::AutoEdit),
        config,
    )
    .await;
    (h, tracker)
}

async fn tracked_read(refused: bool) -> Harness {
    let (mut h, tracker) = prepare_read().await;
    if refused {
        // The first send fails. The next input tries to close the same call.
        h.script.expect_send_err(too_large());
    } else {
        h.script
            .expect_send(after("a1", &[("t1", "c1", "read_file")], "a2", &[], 120));
    }
    h.input("читай");
    let events = h.turn().await;
    assert_eq!(matches!(events.last(), Some(Event::Error { .. })), refused);
    assert!(tracker.get(&Path::new(ROOT).join("a.txt")).is_some());
    h
}

/// Try an edit, read the file again, then retry the edit in a later answer.
async fn require_new_read(mut h: Harness, parent: Option<&str>) {
    let missing = "файл не прочитан в этом сеансе: сначала read_file";
    h.script
        .expect_send(answer(
            parent,
            "u2",
            "a3",
            &[("c2", "edit_file", FILE_ARGS)],
            100,
        ))
        .expect_send(
            SseBuilder::new()
                .tool_message("t2", "a3", "c2", "edit_file", "error", Some(missing))
                .raw(&reply("t2", "a4", &[("c3", "read_file", FILE_ARGS)], 120).build()),
        )
        .expect_send(after(
            "a4",
            &[("t3", "c3", "read_file")],
            "a5",
            &[("c4", "edit_file", FILE_ARGS)],
            140,
        ))
        .expect_send(after("a5", &[("t4", "c4", "edit_file")], "a6", &[], 160));
    h.input("правь");
    let events = h.turn().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let sent = h.script.sent();
    let results = &sent[sent.len() - 3..];
    assert_eq!(
        results[0].1,
        tool_msg("a3", vec![result("c2", ToolStatus::Error, Some(missing))])
    );
    assert_eq!(
        results[1].1,
        tool_msg("a4", vec![result("c3", ToolStatus::Ok, Some("текст"))])
    );
    assert_eq!(
        results[2].1,
        tool_msg("a5", vec![result("c4", ToolStatus::Ok, Some("исправлено"))])
    );
    h.finish().await;
}

#[tokio::test]
async fn new_conversation_requires_a_new_read() {
    let h = tracked_read(false).await;
    h.send(Op::NewConversation);
    h.script.expect_create("conv-2");
    require_new_read(h, None).await;
}

#[tokio::test]
async fn replacing_a_lost_conversation_requires_a_new_read() {
    let h = tracked_read(false).await;
    h.script
        .expect_send_err(ApiError::Http {
            status: 404,
            error_type: Some("resource_not_found".into()),
            message: "Conversation not found".into(),
            retry_after: None,
        })
        .expect_create("conv-2");
    require_new_read(h, None).await;
}

#[tokio::test]
async fn results_that_cannot_fit_even_after_shortening_require_a_new_read() {
    let id = "c".repeat(512 * 1024);
    let (mut h, _) = prepare_read_with_id(&id).await;
    h.input("читай");
    let events = h.turn().await;
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("слишком много места"))));
    assert_eq!(h.sent().len(), 1);
    require_new_read(h, Some("a1")).await;
}

#[tokio::test]
async fn permanently_refused_results_require_a_new_read() {
    let h = tracked_read(true).await;
    h.script.expect_send_err(too_large());
    require_new_read(h, Some("a1")).await;
}

#[tokio::test]
async fn interrupting_after_headers_before_the_result_echo_requires_a_new_read() {
    let (mut h, tracker) = prepare_read().await;
    h.script
        .expect_send(ScriptedStream::new(Vec::<u8>::new()).hang());
    h.input("читай");
    let wait = async {
        while h.sent().len() < 2 || h.script.open_streams() == 0 {
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), wait)
        .await
        .unwrap();
    assert!(tracker.get(&Path::new(ROOT).join("a.txt")).is_some());
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    assert!(events.iter().any(|e| matches!(e, Event::Warning { message }
        if message.contains("read_file") && message.contains("c1"))));
    require_new_read(h, Some("a1")).await;
}

#[tokio::test]
async fn an_unknown_compaction_outcome_requires_a_new_read() {
    for error in [
        ApiError::Timeout {
            kind: TimeoutKind::Request,
        },
        ApiError::Network {
            message: "connection lost".into(),
        },
        ApiError::Http {
            status: 502,
            error_type: None,
            message: "bad gateway".into(),
            retry_after: None,
        },
        ApiError::Decode {
            message: "missing result.status".into(),
        },
    ] {
        let mut h = tracked_read(false).await;
        let expected = error.kind();
        h.script.expect_compact(Err(error));
        h.send(Op::Compact {
            instruction: String::new(),
        });
        let events = h.turn().await;
        assert!(matches!(events.last(), Some(Event::Error { kind, .. }) if *kind == expected));
        require_new_read(h, Some("a2")).await;
    }
}

#[tokio::test]
async fn a_refused_compaction_keeps_the_read_record() {
    let (mut h, tracker) = prepare_read().await;
    h.script
        .expect_send(after("a1", &[("t1", "c1", "read_file")], "a2", &[], 120))
        .expect_compact(Err(ApiError::Http {
            status: 409,
            error_type: None,
            message: "busy".into(),
            retry_after: None,
        }));
    h.input("читай");
    h.turn().await;
    h.send(Op::Compact {
        instruction: String::new(),
    });
    assert!(matches!(
        h.turn().await.last(),
        Some(Event::Error {
            kind: ErrorKind::Conflict,
            ..
        })
    ));
    assert!(tracker.get(&Path::new(ROOT).join("a.txt")).is_some());
    h.finish().await;
}

#[tokio::test]
async fn after_compaction_the_plan_is_resent_and_edits_need_a_new_read() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(answer(
            None,
            "u1",
            "a1",
            &[
                ("c1", "update_plan", "{}"),
                ("c2", "read_file", r#"{"path":"a.txt"}"#),
            ],
            100,
        ))
        .expect_send(after(
            "a1",
            &[("t1", "c1", "update_plan"), ("t2", "c2", "read_file")],
            "a2",
            &[],
            850,
        ))
        .expect_compact(Ok(CompactStatus::Finished))
        .expect_send(answer(
            Some("a2"),
            "u2",
            "a3",
            &[("c3", "edit_file", r#"{"path":"a.txt"}"#)],
            120,
        ))
        .expect_send(after("a3", &[("t3", "c3", "edit_file")], "a4", &[], 130))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        tracked_tools(),
        policy(PermissionMode::AutoEdit),
        compact_config(true),
    )
    .await;

    h.input("план и чтение");
    let events = h.turn().await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::PlanUpdated { .. })),
        "the tool's event reaches the front end: {events:?}"
    );

    h.input("правь");
    let events = h.turn().await;
    assert!(events.contains(&Event::Compacted {
        status: "compact_finished".into()
    }));
    let sent = h.sent();
    let plan = "Current plan (kept over the compaction of the conversation):\nчиню опечатку\n[x] найти\n[~] исправить";
    assert_eq!(
        sent[2],
        h.user(Some("a2"), &format!("{ENV}\n{plan}\n\nправь"))
    );
    assert_eq!(
        sent[3],
        tool_msg(
            "a3",
            vec![result(
                "c3",
                ToolStatus::Error,
                Some("файл не прочитан в этом сеансе: сначала read_file")
            )]
        )
    );
    h.finish().await;
}

#[tokio::test]
async fn compact_limited_warns_with_the_new_hint() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."))
        .expect_compact(Ok(CompactStatus::Limited))
        .always_budget(Ok(budget()));
    let mut h = Harness::start(
        script,
        ToolRegistry::new(),
        policy(PermissionMode::Ask),
        compact_config(true),
    )
    .await;
    h.input("раз");
    h.turn().await;
    h.send(Op::Compact {
        instruction: String::new(),
    });
    let events = h.until(|e| matches!(e, Event::Warning { .. })).await;
    assert_eq!(
        events,
        [
            Event::Compacted {
                status: "compact_limited".into()
            },
            Event::Warning {
                message: "диалог сжат не полностью (compact_limited): контекст почти исчерпан, \
                          начните новый диалог командой /new"
                    .into()
            }
        ]
    );
    h.finish().await;
}

const LIMITED: &str = "диалог сжат не полностью (compact_limited): контекст почти исчерпан, \
                       начните новый диалог командой /new";

fn warnings(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| matches!(e, Event::Warning { .. }))
        .collect()
}

/// A turn of `rounds` tool rounds whose usage stays at 0.95 of the context, then a second
/// turn at the same usage: one compaction before the first round, no more.
async fn compaction_that_does_not_shrink(
    answer_to_compact: Result<CompactStatus, ApiError>,
    warning: &str,
) {
    const ROUNDS: usize = 6;
    let script = ScriptedBackend::new();
    let log = Log::default();
    let call = |i: usize| (format!("c{i}"), format!(r#"{{"path":"f{i}"}}"#));
    let (c1, args1) = call(1);
    script.expect_create("conv-1").expect_send(answer(
        None,
        "u1",
        "a1",
        &[(c1.as_str(), "read_file", args1.as_str())],
        950,
    ));
    script.expect_compact(answer_to_compact);
    for i in 1..=ROUNDS {
        let (id, _) = call(i);
        let (next, next_args) = call(i + 1);
        let calls: Vec<(&str, &str, &str)> = if i < ROUNDS {
            vec![(next.as_str(), "read_file", next_args.as_str())]
        } else {
            vec![]
        };
        let (parent, echo, uuid) = (format!("a{i}"), format!("t{i}"), format!("a{}", i + 1));
        script.expect_send(after(
            &parent,
            &[(echo.as_str(), id.as_str(), "read_file")],
            &uuid,
            &calls,
            950,
        ));
    }
    let last = format!("a{}", ROUNDS + 1);
    script
        .expect_send(answer(Some(&last), "u2", "b1", &[], 950))
        .always_budget(Ok(budget()));
    let tools = registry(vec![FakeTool::new("read_file", Risk::ReadOnly, &log)]);
    let mut h = Harness::start(
        script,
        tools,
        policy(PermissionMode::Ask),
        compact_config(true),
    )
    .await;

    h.input("читай всё");
    let mut events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { last_message_uuid: Some(l), .. }) if *l == last),
        "{events:?}"
    );
    h.input("дальше");
    events.extend(h.turn().await);
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));

    let calls = h.script.calls();
    assert_eq!(kinds(&calls)[..3], ["send", "compact", "send"]);
    let compacts = kinds(&calls).iter().filter(|k| **k == "compact").count();
    assert_eq!(compacts, 1, "{:?}", kinds(&calls));
    let warnings = warnings(&events);
    assert_eq!(warnings.len(), 1, "{events:?}");
    assert!(
        matches!(warnings[0], Event::Warning { message } if message.contains(warning)),
        "{warnings:?}"
    );
    h.finish().await;
}

#[tokio::test]
async fn a_limited_compaction_that_does_not_shrink_runs_once_and_warns_once() {
    compaction_that_does_not_shrink(Ok(CompactStatus::Limited), LIMITED).await;
}

#[tokio::test]
async fn a_failed_auto_compaction_runs_once_and_warns_once() {
    compaction_that_does_not_shrink(
        Err(ApiError::Http {
            status: 500,
            error_type: Some("internal".into()),
            message: "boom".into(),
            retry_after: None,
        }),
        "boom",
    )
    .await;
}

/// Turns with the given usage of a 1000-token context; `compact_before[i]`: the turn `i` starts
/// with an auto-compaction (threshold 0.80).
async fn turns_with_usage(usage: &[u64], compact_before: &[bool], threshold: f64) {
    let script = ScriptedBackend::new();
    script.expect_create("conv-1");
    let mut parent: Option<String> = None;
    for (i, (total, compacts)) in usage.iter().zip(compact_before).enumerate() {
        if *compacts {
            script.expect_compact(Ok(CompactStatus::Finished));
        }
        let (user, assistant) = (format!("u{i}"), format!("a{i}"));
        script.expect_send(answer(parent.as_deref(), &user, &assistant, &[], *total));
        parent = Some(assistant);
    }
    script.always_budget(Ok(budget()));
    let mut config = compact_config(true);
    config.compact.auto_threshold = Ratio::new(threshold).unwrap();
    let mut h = Harness::start(
        script,
        ToolRegistry::new(),
        policy(PermissionMode::Ask),
        config,
    )
    .await;
    for (i, compacts) in compact_before.iter().enumerate() {
        h.input(&format!("ход {i}"));
        let events = h.turn().await;
        assert!(
            matches!(events.last(), Some(Event::TurnCompleted { .. })),
            "{events:?}"
        );
        assert_eq!(
            events.iter().any(|e| matches!(e, Event::Compacted { .. })),
            *compacts,
            "turn {i}: {events:?}"
        );
        assert!(warnings(&events).is_empty(), "{events:?}");
    }
    h.finish().await;
}

#[tokio::test]
async fn after_a_compaction_that_did_not_shrink_the_context_must_drop_below_the_threshold() {
    // 0.85 -> compaction, still 0.85 -> held; 0.30 releases; 0.85 -> compacts again.
    turns_with_usage(
        &[850, 850, 850, 300, 850, 100],
        &[false, true, false, false, false, true],
        0.80,
    )
    .await;
}

#[tokio::test]
async fn after_a_compaction_ten_percent_of_max_context_allows_the_next_one() {
    // Threshold 0.50: 0.50 -> compaction, 0.55 after it -> held, 0.64 still held,
    // 0.65 (0.55 + 0.10) releases -> compacts again.
    turns_with_usage(
        &[500, 550, 640, 650, 100],
        &[false, true, false, false, true],
        0.50,
    )
    .await;
}

#[tokio::test]
async fn the_first_usage_after_compaction_can_already_release_the_hold() {
    // The first report includes the new turn. Growth is still measured from 850.
    turns_with_usage(&[850, 949, 100], &[false, true, false], 0.80).await;
    turns_with_usage(&[850, 950, 100], &[false, true, true], 0.80).await;
}

#[tokio::test]
async fn at_the_default_threshold_a_compaction_that_did_not_shrink_is_released_by_growth() {
    // Threshold 0.80: 0.85 -> compaction, 0.85 after it -> held, 0.94 still held,
    // 0.95 (0.85 + 0.10) releases -> compacts again.
    turns_with_usage(
        &[850, 850, 940, 950, 100],
        &[false, true, false, false, true],
        0.80,
    )
    .await;
}

/// One turn of tool rounds: `usage[0]` answers the user message, `usage[i]` the results of
/// round `i`; every reply but the last asks for one more call. `compact_after[i]`: a
/// compaction comes right after the reply to round `i` (the in-turn check, 0.92).
async fn rounds_with_usage(usage: &[u64], compact_after: &[usize]) {
    let script = ScriptedBackend::new();
    let log = Log::default();
    let call = |i: usize| (format!("c{i}"), format!(r#"{{"path":"f{i}"}}"#));
    let (c0, args0) = call(0);
    script.expect_create("conv-1").expect_send(answer(
        None,
        "u1",
        "a0",
        &[(c0.as_str(), "read_file", args0.as_str())],
        usage[0],
    ));
    let last = usage.len() - 1;
    for (i, total) in usage.iter().enumerate().skip(1) {
        let (id, _) = call(i - 1);
        let (next, next_args) = call(i);
        let calls: Vec<(&str, &str, &str)> = if i < last {
            vec![(next.as_str(), "read_file", next_args.as_str())]
        } else {
            vec![]
        };
        let (parent, echo, uuid) = (format!("a{}", i - 1), format!("t{i}"), format!("a{i}"));
        script.expect_send(after(
            &parent,
            &[(echo.as_str(), id.as_str(), "read_file")],
            &uuid,
            &calls,
            *total,
        ));
        if compact_after.contains(&i) {
            script.expect_compact(Ok(CompactStatus::Finished));
        }
    }
    script.always_budget(Ok(budget()));
    let tools = registry(vec![FakeTool::new("read_file", Risk::ReadOnly, &log)]);
    let mut h = Harness::start(
        script,
        tools,
        policy(PermissionMode::Ask),
        compact_config(true),
    )
    .await;
    h.input("читай всё");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    let compacts = events
        .iter()
        .filter(|e| matches!(e, Event::Compacted { .. }))
        .count();
    assert_eq!(compacts, compact_after.len(), "{events:?}");
    h.finish().await;
}

#[tokio::test]
async fn in_a_turn_a_compaction_that_shrank_under_092_lets_the_next_one_run() {
    // 0.93 -> compaction; 0.88 after it (above 0.80, under 0.92) releases the in-turn check:
    // 0.93 again -> compacts again.
    rounds_with_usage(&[500, 930, 880, 930, 500], &[1, 3]).await;
}

#[tokio::test]
async fn in_a_turn_a_compaction_that_did_not_shrink_is_held_until_growth() {
    // 0.93 -> compaction; 0.93 after it -> held; 0.95, 0.96 still held (no growth of 0.10).
    rounds_with_usage(&[500, 930, 930, 950, 960, 500], &[1]).await;
}
