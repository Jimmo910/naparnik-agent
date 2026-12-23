//! `ToolOutputDelta`: a tool learns the id of the call it runs (`ToolContext::call_id`), so the
//! live output it emits is attributed to the right call, in parallel reads and sequential calls.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::{Harness, budget, config, policy};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::{Value, json};

/// Emits one delta naming the call id it was given, then answers.
struct Echo {
    name: &'static str,
    risk: Risk,
}

#[async_trait]
impl Tool for Echo {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.to_owned(),
            description: self.name.to_owned(),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        self.risk
    }

    fn summary(&self, _: &Value, _: &ToolContext) -> String {
        String::new()
    }

    async fn run(&self, _: Value, ctx: &ToolContext) -> ToolOutput {
        let id = ctx.call_id.clone().unwrap_or_default();
        ctx.emit(Event::ToolOutputDelta {
            call_id: id.clone(),
            text: format!("вывод {id}\n"),
        });
        ToolOutput::ok("done")
    }
}

#[tokio::test]
async fn deltas_carry_the_id_of_their_call() {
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
                    &[
                        ("r1", "look", "{}"),
                        ("r2", "look", "{}"),
                        ("x1", "run", "{}"),
                    ],
                    "tool_calls",
                    None,
                ),
        )
        .expect_send(
            SseBuilder::new()
                .assistant_start("a2", "t3")
                .assistant_final("a2", "t3", "Всё.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    let mut tools = ToolRegistry::new();
    for (name, risk) in [("look", Risk::ReadOnly), ("run", Risk::Execute)] {
        tools.register(Arc::new(Echo { name, risk })).unwrap();
    }
    let mut h = Harness::start(script, tools, policy(PermissionMode::FullAuto), config()).await;

    h.input("go");
    let events = h.turn().await;

    let mut deltas: Vec<(String, String)> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolOutputDelta { call_id, text } => Some((call_id.clone(), text.clone())),
            _ => None,
        })
        .collect();
    deltas.sort();
    assert_eq!(
        deltas,
        [
            ("r1".to_owned(), "вывод r1\n".to_owned()),
            ("r2".to_owned(), "вывод r2\n".to_owned()),
            ("x1".to_owned(), "вывод x1\n".to_owned()),
        ]
    );
    // Each delta comes after the start of its call and before its end.
    for id in ["r1", "r2", "x1"] {
        let pos = |pred: &dyn Fn(&Event) -> bool| events.iter().position(pred).unwrap();
        let started =
            pos(&|e| matches!(e, Event::ToolCallStarted { call_id, .. } if call_id == id));
        let delta = pos(&|e| matches!(e, Event::ToolOutputDelta { call_id, .. } if call_id == id));
        let finished =
            pos(&|e| matches!(e, Event::ToolCallFinished { call_id, .. } if call_id == id));
        assert!(started < delta && delta < finished, "{id}: {events:?}");
    }
    h.finish().await;
}
