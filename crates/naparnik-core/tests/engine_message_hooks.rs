//! The `user_message` hook runs once for a message, however many times the message is sent.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::{FakeTool, Harness, Log, budget, config, policy, registry};
use naparnik_api::{ApiError, OutgoingContent, Role};
use naparnik_core::config::{HookEvent, PermissionMode};
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::protocol::{Event, Op, Risk};
use naparnik_core::queue::Queued;
use naparnik_core::tool::ToolContext;
use naparnik_testkit::{ScriptedBackend, ScriptedStream, SseBuilder};

/// A hook that keeps the messages it ran for and adds `run N` to each.
#[derive(Clone, Default)]
struct Hook(Arc<Mutex<Vec<String>>>);

impl Hook {
    fn runs(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl HookRunner for Hook {
    fn wants(&self, event: HookEvent, _: Option<&str>) -> bool {
        event == HookEvent::UserMessage
    }

    async fn run(&self, call: HookCall, _: &ToolContext) -> HookAnswer {
        let mut runs = self.0.lock().unwrap();
        runs.push(call.data["text"].as_str().unwrap().to_owned());
        HookAnswer {
            refusal: None,
            texts: vec![format!("run {}", runs.len())],
        }
    }
}

async fn start(script: ScriptedBackend, hook: &Hook) -> Harness {
    script.always_budget(Ok(budget()));
    let mut config = config();
    config.hooks = Some(Arc::new(hook.clone()));
    let tools = registry(vec![FakeTool::new(
        "edit_file",
        Risk::Edit,
        &Log::default(),
    )]);
    Harness::start(script, tools, policy(PermissionMode::FullAuto), config).await
}

fn lost() -> ApiError {
    ApiError::Network {
        message: "lost".to_owned(),
    }
}

/// A turn that ends with an answer.
async fn answered(h: &mut Harness, text: &str) {
    h.input(text);
    let events = h.turn().await;
    let done = matches!(events.last(), Some(Event::TurnCompleted { .. }));
    assert!(done, "{events:?}");
}

/// A turn that ends with an error.
async fn failed(h: &mut Harness, text: &str) {
    h.input(text);
    let events = h.turn().await;
    let error = matches!(events.last(), Some(Event::Error { .. }));
    assert!(error, "{events:?}");
}

/// The user messages as they were sent.
fn sent(h: &Harness) -> Vec<String> {
    let text = |content| match content {
        OutgoingContent::Text(text) => Some(text),
        OutgoingContent::ToolResults(_) => None,
    };
    let messages = h.sent().into_iter().filter(|m| m.role == Role::User);
    messages.filter_map(|m| text(m.content)).collect()
}

#[tokio::test]
async fn a_message_sent_again_after_a_network_error_does_not_run_the_hook_again() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send_err(lost())
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let hook = Hook::default();
    let mut h = start(script, &hook).await;
    failed(&mut h, "привет").await;
    answered(&mut h, "привет").await;
    assert_eq!(hook.runs(), ["привет"]);
    let messages = sent(&h);
    assert!(messages[0].contains("run 1"), "{messages:?}");
    assert_eq!(messages[0], messages[1], "the text of the hook goes too");

    // Answered: the same words are a new message now.
    answered(&mut h, "привет").await;
    assert_eq!(hook.runs(), ["привет", "привет"]);
    assert!(sent(&h)[2].contains("run 2"));
    h.finish().await;
}

#[tokio::test]
async fn another_text_after_a_failure_is_a_new_message() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send_err(lost())
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."));
    let hook = Hook::default();
    let mut h = start(script, &hook).await;
    failed(&mut h, "раз").await;
    answered(&mut h, "два").await;
    assert_eq!(hook.runs(), ["раз", "два"]);
    h.finish().await;
}

/// The answer was cut and is not saved: the user is asked to send the message again.
#[tokio::test]
async fn a_message_sent_again_after_a_cut_answer_does_not_run_the_hook_again() {
    let script = ScriptedBackend::new();
    let cut = ScriptedStream::sse(SseBuilder::answer("u1", "a1", "Готово.")).cut_after(2);
    script
        .expect_create("conv-1")
        .expect_send(cut)
        .expect_get_conversation(Ok(()))
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."));
    let hook = Hook::default();
    let mut h = start(script, &hook).await;
    failed(&mut h, "вопрос").await;
    answered(&mut h, "вопрос").await;
    assert_eq!(hook.runs(), ["вопрос"]);
    h.finish().await;
}

/// The server has the message and the user stopped the answer: the same words are a new message.
#[tokio::test]
async fn the_same_text_after_an_interrupted_answer_runs_the_hook() {
    let script = ScriptedBackend::new();
    let begun = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .text("a1", "Думаю");
    script
        .expect_create("conv-1")
        .expect_send(ScriptedStream::sse(begun).hang())
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."));
    let hook = Hook::default();
    let mut h = start(script, &hook).await;
    h.input("вопрос");
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted), "{events:?}");
    answered(&mut h, "вопрос").await;
    assert_eq!(hook.runs(), ["вопрос", "вопрос"]);
    h.finish().await;
}

/// A message typed during a turn was not delivered and starts the next turn.
#[tokio::test]
async fn a_message_from_the_queue_that_was_not_sent_does_not_run_the_hook_again() {
    let calls = [("c1", "edit_file", r#"{"path":"a.txt"}"#)];
    let first = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &calls, "tool_calls", None);
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(first)
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "edit_file", "ok", None))
        .expect_send_err(lost())
        .expect_send(SseBuilder::answer("u2", "a2", "Готово."));
    let hook = Hook::default();
    let mut h = start(script, &hook).await;
    h.engine.queue.push(Queued::Message("замечание".to_owned()));
    failed(&mut h, "вопрос").await;
    let back = h.engine.queue.take_next().unwrap();
    answered(&mut h, back.text()).await;
    assert_eq!(hook.runs(), ["вопрос", "замечание"]);
    let messages = sent(&h);
    assert_eq!(messages.len(), 3);
    assert!(messages[2].contains("run 2"), "{messages:?}");
    h.finish().await;
}
