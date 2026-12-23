//! The engine's tests live here (integration tests): `naparnik-testkit` depends on this crate, so
//! its `ScriptedBackend` is usable only from `tests/`, not from unit tests. This file checks that
//! the wiring works through `Arc<dyn Backend>`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use futures_util::StreamExt;
use naparnik_api::{ConversationParams, OutgoingMessage, StreamEvent};
use naparnik_core::backend::Backend;
use naparnik_testkit::{ScriptedBackend, SseBuilder};

#[tokio::test]
async fn scripted_backend_works_as_dyn_backend() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Готово."));
    let backend: Arc<dyn Backend> = script.shared();

    let conversation = backend
        .create_conversation(&ConversationParams::default())
        .await
        .unwrap();
    let message = OutgoingMessage::user(None, "вопрос", Vec::new());
    let mut stream = backend.send(&conversation, &message).await.unwrap();
    let mut text = None;
    while let Some(event) = stream.next().await {
        if let StreamEvent::AssistantMessage(m) = event.unwrap() {
            text = Some(m.text);
        }
    }

    assert_eq!(text.as_deref(), Some("Готово."));
    assert_eq!(script.sent(), vec![("conv-1".to_owned(), message)]);
    script.verify();
}
