use futures_util::TryStreamExt;
use naparnik_api::{ApiKey, ClientBuilder, OutgoingMessage, StreamEvent};
use naparnik_core::backend::Backend;
use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder};
use serde_json::json;

#[tokio::test]
async fn unknown_context_size_keeps_the_conversation_usable() {
    let conversation = "00000000-0000-4000-8000-000000000a01";
    let user = "00000000-0000-4000-8000-000000000a02";
    let assistant = "00000000-0000-4000-8000-000000000a03";
    let path = format!("/public/v1/conversations/{conversation}");
    let server = MockServer::start();
    server
        .expect_request(Expectation::get(&format!("{path}/context_tokens")).respond(
            MockResponse::api_error(404, "resource_not_found", json!("No count")),
        ))
        .expect_request(
            Expectation::post(&format!("{path}/messages")).respond(MockResponse::sse(
                SseBuilder::answer(user, assistant, "ok").into_bytes(),
            )),
        );
    let client = ClientBuilder::new(ApiKey::parse("test-key-6d1f0c").unwrap())
        .base_url(server.url())
        .build()
        .unwrap();
    let backend: &dyn Backend = &client;
    assert_eq!(backend.context_tokens(conversation).await.unwrap(), None);

    let message = OutgoingMessage::user(None, "hello", vec![]);
    let stream = backend.send(conversation, &message).await.unwrap();
    let events: Vec<_> = stream.try_collect().await.unwrap();
    assert!(matches!(
        events.last(),
        Some(StreamEvent::AssistantMessage(_))
    ));
    server.verify();
}
