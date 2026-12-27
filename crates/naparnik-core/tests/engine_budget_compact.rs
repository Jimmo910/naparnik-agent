//! The budget fetch after a turn and the `Compact` op never block the engine: the budget has a
//! timeout and both give way to an interrupt.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use common::{Harness, budget, config, policy};
use naparnik_api::{
    ApiError, Budget, CompactStatus, ContextTokens, ConversationMessage, ConversationParams,
    EventStream, OutgoingMessage,
};
use naparnik_core::backend::Backend;
use naparnik_core::config::PermissionMode;
use naparnik_core::engine::{BUDGET_TIMEOUT, Engine};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use tokio::sync::Notify;

const QUICK: Duration = Duration::from_secs(2);

/// The script, except that `budget` and/or `compact` never answer (they signal `called`).
struct Hanging {
    inner: Arc<dyn Backend>,
    budget: bool,
    compact: bool,
    called: Arc<Notify>,
}

#[async_trait]
impl Backend for Hanging {
    async fn create_conversation(&self, params: &ConversationParams) -> Result<String, ApiError> {
        self.inner.create_conversation(params).await
    }

    async fn send(
        &self,
        conversation: &str,
        message: &OutgoingMessage,
    ) -> Result<EventStream, ApiError> {
        self.inner.send(conversation, message).await
    }

    async fn budget(&self) -> Result<Budget, ApiError> {
        if !self.budget {
            return self.inner.budget().await;
        }
        self.called.notify_one();
        std::future::pending().await
    }

    async fn compact(
        &self,
        conversation: &str,
        instruction: &str,
    ) -> Result<CompactStatus, ApiError> {
        if !self.compact {
            return self.inner.compact(conversation, instruction).await;
        }
        self.called.notify_one();
        std::future::pending().await
    }

    async fn context_tokens(&self, conversation: &str) -> Result<Option<ContextTokens>, ApiError> {
        self.inner.context_tokens(conversation).await
    }

    async fn delete_conversation(&self, conversation: &str) -> Result<(), ApiError> {
        self.inner.delete_conversation(conversation).await
    }

    async fn get_conversation(
        &self,
        conversation: &str,
    ) -> Result<Vec<ConversationMessage>, ApiError> {
        self.inner.get_conversation(conversation).await
    }
}

async fn start(script: ScriptedBackend, budget: bool, compact: bool) -> (Harness, Arc<Notify>) {
    let called = Arc::new(Notify::new());
    let backend = Arc::new(Hanging {
        inner: script.shared(),
        budget,
        compact,
        called: Arc::clone(&called),
    });
    let tools = ToolRegistry::new();
    let engine = Engine::spawn(
        backend,
        tools.clone(),
        policy(PermissionMode::Ask),
        config(),
    );
    let mut h = Harness {
        script,
        engine,
        tools,
    };
    assert!(matches!(h.next().await, Event::SessionStarted { .. }));
    (h, called)
}

#[tokio::test(start_paused = true)]
async fn a_hanging_budget_delays_turn_completed_by_the_timeout_only() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."));
    let (mut h, _called) = start(script, true, false).await;

    let started = tokio::time::Instant::now();
    h.input("привет");
    let mut events = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(3600), h.engine.events.recv())
            .await
            .expect("no TurnCompleted: the budget fetch blocks the turn")
            .unwrap();
        let done = matches!(event, Event::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
    }
    let waited = started.elapsed();
    assert_eq!(BUDGET_TIMEOUT, Duration::from_secs(10));
    assert!(
        waited >= BUDGET_TIMEOUT && waited < BUDGET_TIMEOUT + Duration::from_secs(1),
        "{waited:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, Event::Budget { .. })),
        "{events:?}"
    );
    assert!(
        matches!(
            events.last(),
            Some(Event::TurnCompleted { last_message_uuid: Some(leaf), .. }) if leaf == "a1"
        ),
        "{events:?}"
    );
    h.finish().await;
}

#[tokio::test]
async fn interrupt_during_the_budget_fetch_completes_the_turn_at_once() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."));
    let (mut h, called) = start(script, true, false).await;

    h.input("привет");
    tokio::time::timeout(QUICK, called.notified())
        .await
        .expect("the budget was not fetched");
    let asked = tokio::time::Instant::now();
    h.send(Op::Interrupt);
    let events = h.turn().await;
    assert!(asked.elapsed() < QUICK, "{:?}", asked.elapsed());
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Budget { .. } | Event::TurnInterrupted)),
        "{events:?}"
    );
    h.finish().await;
}

#[tokio::test]
async fn compact_gives_way_to_an_interrupt() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."))
        .always_budget(Ok(budget()));
    let (mut h, called) = start(script, false, true).await;

    h.input("раз");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );

    h.send(Op::Compact {
        instruction: String::new(),
    });
    tokio::time::timeout(QUICK, called.notified())
        .await
        .expect("compact was not called");
    h.send(Op::Interrupt);
    let events = h.until(|e| matches!(e, Event::Warning { .. })).await;
    assert_eq!(events.len(), 1, "{events:?}");

    // The engine serves the next input.
    h.input("два");
    let events = h.turn().await;
    assert!(
        matches!(events.last(), Some(Event::TurnCompleted { .. })),
        "{events:?}"
    );
    assert_eq!(h.sent()[1], h.user(Some("a1"), "два"));
    h.finish().await;
}
