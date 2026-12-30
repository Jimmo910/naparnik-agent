//! Agents of one session share their last successful budget reading.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use naparnik_api::{
    ApiError, Budget, BudgetLimits, CompactStatus, ContextTokens, ConversationMessage,
    ConversationParams, EventStream, OutgoingMessage,
};
use naparnik_core::backend::Backend;
use naparnik_core::engine::BUDGET_TIMEOUT;

// Leave time for the engine to receive the saved reading before it drops the request.
const FALLBACK_AFTER: Duration = BUDGET_TIMEOUT.saturating_sub(Duration::from_secs(1));

pub(super) struct LastBudget {
    inner: Arc<dyn Backend>,
    last: Mutex<BudgetLimits>,
}

impl LastBudget {
    pub(super) fn new(inner: Arc<dyn Backend>) -> Self {
        Self {
            inner,
            last: Mutex::default(),
        }
    }

    fn discard_expired(limits: &mut BudgetLimits) {
        let now = Timestamp::now();
        for limit in [&mut limits.sliding_5h, &mut limits.weekly] {
            let reset = limit.as_ref().and_then(|l| l.resets_at.as_deref());
            if let Some(at) = reset.and_then(|s| s.parse::<Timestamp>().ok())
                && at <= now
            {
                *limit = None;
            }
        }
    }

    fn current(&self) -> Option<Budget> {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        Self::discard_expired(&mut last);
        (last.sliding_5h.is_some() || last.weekly.is_some()).then(|| Budget {
            limits: last.clone(),
        })
    }

    async fn read(
        &self,
        wait: Duration,
        request: impl Future<Output = Result<Budget, ApiError>>,
    ) -> Result<Budget, ApiError> {
        let mut request = std::pin::pin!(request);
        let result = match tokio::time::timeout(wait, &mut request).await {
            Ok(result) => result,
            Err(_) => {
                if let Some(budget) = self.current() {
                    return Ok(budget);
                }
                // With no reading, give the same request the full engine timeout.
                request.await
            }
        };
        match result {
            Ok(budget) => {
                let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
                last.clone_from(&budget.limits);
                Ok(budget)
            }
            Err(error) => self.current().ok_or(error),
        }
    }
}

#[async_trait]
impl Backend for LastBudget {
    fn attachment_client(&self) -> Option<naparnik_api::Client> {
        self.inner.attachment_client()
    }

    async fn budget(&self) -> Result<Budget, ApiError> {
        self.read(FALLBACK_AFTER, self.inner.budget()).await
    }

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

    async fn compact(
        &self,
        conversation: &str,
        instruction: &str,
    ) -> Result<CompactStatus, ApiError> {
        self.inner.compact(conversation, instruction).await
    }

    async fn context_tokens(&self, conversation: &str) -> Result<Option<ContextTokens>, ApiError> {
        self.inner.context_tokens(conversation).await
    }

    async fn delete_conversation(&self, conversation: &str) -> Result<(), ApiError> {
        self.inner.delete_conversation(conversation).await
    }

    async fn set_title(&self, conversation: &str, title: &str) -> Result<(), ApiError> {
        self.inner.set_title(conversation, title).await
    }

    async fn get_conversation(
        &self,
        conversation: &str,
    ) -> Result<Vec<ConversationMessage>, ApiError> {
        self.inner.get_conversation(conversation).await
    }
}

#[cfg(test)]
#[path = "last_budget/attachments.rs"]
mod attachments;

#[cfg(test)]
mod tests {
    use naparnik_api::BudgetLimit;
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op};
    use naparnik_testkit::{Expectation, MockResponse, MockServer, ScriptedBackend, SseBuilder};
    use serde_json::json;

    use super::*;
    use crate::context::Context;
    use crate::session::{self, Mcp, Setup, Source};

    fn measured(used_percent: f64) -> Budget {
        Budget {
            limits: BudgetLimits {
                sliding_5h: Some(BudgetLimit {
                    used_percent,
                    resets_at: None,
                }),
                weekly: None,
            },
        }
    }

    fn failure() -> ApiError {
        ApiError::Network {
            message: "offline".into(),
        }
    }

    #[tokio::test]
    async fn only_a_successful_request_replaces_the_reading() {
        let fake = ScriptedBackend::new();
        fake.expect_budget(Err(failure()))
            .expect_budget(Ok(measured(99.9)))
            .expect_budget(Err(failure()))
            .expect_budget(Ok(measured(1.0)))
            .expect_budget(Err(failure()));
        let backend = LastBudget::new(fake.shared());
        assert_eq!(backend.budget().await, Err(failure()));
        assert_eq!(backend.budget().await, Ok(measured(99.9)));
        assert_eq!(backend.budget().await, Ok(measured(99.9)));
        assert_eq!(backend.budget().await, Ok(measured(1.0)));
        assert_eq!(backend.budget().await, Ok(measured(1.0)));
        fake.verify();
    }

    #[tokio::test]
    async fn a_stalled_request_returns_the_reading_before_the_engine_timeout() {
        let fake = ScriptedBackend::new();
        fake.expect_budget(Ok(measured(99.9)));
        let backend = LastBudget::new(fake.shared());
        assert_eq!(backend.budget().await, Ok(measured(99.9)));
        assert!(FALLBACK_AFTER < BUDGET_TIMEOUT);
        let stalled = backend.read(Duration::ZERO, std::future::pending());
        let result = tokio::time::timeout(BUDGET_TIMEOUT, stalled).await.unwrap();
        assert_eq!(result, Ok(measured(99.9)));
    }

    #[tokio::test]
    async fn without_a_reading_the_original_request_can_still_finish() {
        let fake = ScriptedBackend::new();
        let backend = LastBudget::new(fake.shared());
        let slow = async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Ok(measured(99.9))
        };
        let result = backend.read(Duration::ZERO, slow).await;
        assert_eq!(result, Ok(measured(99.9)));
        fake.expect_budget(Err(failure()));
        assert_eq!(backend.budget().await, result);
    }

    #[tokio::test]
    async fn a_fresh_reading_is_kept_when_the_local_clock_is_ahead() {
        let mut reading = measured(99.0);
        // The service still has 30 minutes until reset, but the local clock is past it.
        let limit = reading.limits.sliding_5h.as_mut().unwrap();
        limit.resets_at = Some("2000-01-01T00:30:00Z".into());
        let fake = ScriptedBackend::new();
        fake.expect_budget(Ok(reading.clone()))
            .expect_budget(Err(failure()));
        let backend = LastBudget::new(fake.shared());
        assert_eq!(backend.budget().await, Ok(reading));
        assert_eq!(backend.budget().await, Err(failure()));
    }

    #[tokio::test]
    async fn each_limit_expires_at_its_own_reset() {
        let expired = BudgetLimit {
            used_percent: 99.9,
            resets_at: Some("2000-01-01T00:00:00+07:00".into()),
        };
        let mut reading = measured(1.0);
        reading.limits.weekly = Some(expired.clone());
        let fake = ScriptedBackend::new();
        fake.expect_budget(Ok(reading.clone()))
            .expect_budget(Err(failure()))
            .expect_budget(Err(failure()));
        let backend = LastBudget::new(fake.shared());
        assert_eq!(backend.budget().await, Ok(reading));
        assert_eq!(backend.budget().await, Ok(measured(1.0)));
        // The remaining limit resets between lookups.
        backend.last.lock().unwrap().sliding_5h = Some(expired);
        assert_eq!(backend.budget().await, Err(failure()));
    }

    /// Ask for two agents in separate rounds so their budget requests have a fixed order.
    fn two_agents(server: &MockServer) {
        let conversation = "00000000-0000-4000-8000-000000000001";
        let messages = format!("/public/v1/conversations/{conversation}/messages");
        let created = json!({"uuid": conversation});
        server.expect_request(
            Expectation::post("/public/v1/conversations")
                .respond(MockResponse::json(200, &created)),
        );
        let high = json!({"limits": {"sliding_5h": {"used_percent": 99.9}}});
        let reading = MockResponse::json(200, &high);
        let mut reply = SseBuilder::new().user_echo("u1", None);
        for (parent, answer, call, echo, title, budget) in [
            ("u1", "a1", "c1", "t1", "first", reading),
            ("t1", "a2", "c2", "t2", "second", MockResponse::empty(400)),
        ] {
            let args = json!({"title": title, "task": title, "role": "research"}).to_string();
            let calls = [(call, "run_agent", args.as_str())];
            let start = reply.assistant_start(answer, parent);
            let stream = start.assistant_final(answer, parent, "", &calls, "tool_calls", None);
            server.expect_request(
                Expectation::post(&messages).respond(MockResponse::sse(stream.into_bytes())),
            );
            server.expect_request(Expectation::get("/public/v1/budget").respond(budget));
            reply = SseBuilder::new().tool_message(echo, answer, call, "run_agent", "error", None);
        }
        let start = reply.assistant_start("a3", "t2");
        let done = start.assistant_final("a3", "t2", "done", &[], "stop", None);
        server.expect_request(
            Expectation::post(&messages).respond(MockResponse::sse(done.into_bytes())),
        );
        server.expect_request(
            Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &high)),
        );
    }

    #[tokio::test]
    async fn an_agent_fallback_does_not_publish_another_measurement() {
        let tmp = tempfile::tempdir().unwrap();
        let server = MockServer::start();
        let ctx = Context::fixture(tmp.path(), &server.url(), "fake-key").unwrap();
        let body = json!({"limits":{"weekly":{"used_percent":17.2}}});
        let get = || Expectation::get("/public/v1/budget");
        server.expect_request(get().respond(MockResponse::json(200, &body)));
        server.expect_request(get().respond(MockResponse::empty(400)));
        let backend = LastBudget::new(Arc::new(ctx.client().unwrap()));
        let first = backend.budget().await.unwrap();
        let file = ctx.dirs.budget_file();
        let saved = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(saved) = std::fs::read(&file) {
                    break saved;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let reading: serde_json::Value = serde_json::from_slice(&saved).unwrap();
        assert_eq!(reading["limits"]["weekly"]["used_percent"], 17.2);
        assert_eq!(backend.budget().await.unwrap(), first);
        assert_eq!(std::fs::read(file).unwrap(), saved);
        server.verify();
    }

    #[tokio::test]
    async fn the_second_agent_asks_before_starting_when_its_budget_request_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let server = MockServer::start();
        two_agents(&server);
        let ctx = Context::fixture(tmp.path(), &server.url(), "fake-key").unwrap();
        let setup = Setup {
            mode: Some(PermissionMode::FullAuto),
            max_rounds: None,
            non_interactive: false,
            persist_rules: false,
            ignore_budget: false,
            prefetch_budget: false,
            yolo: false,
        };
        let source = Source::New { journal: false };
        let mut session = session::start(&ctx, setup, source, Mcp::Start)
            .await
            .unwrap();
        let handle = &mut session.handle;
        handle
            .ops
            .send(Op::UserInput { text: "go".into() })
            .unwrap();
        let mut questions = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), handle.events.recv())
                .await
                .unwrap()
                .unwrap();
            match event {
                Event::ApprovalRequested {
                    request_id,
                    kind,
                    reason,
                    ..
                } => {
                    assert_eq!(kind, ApprovalKind::ContinueTurn);
                    questions.push(reason.unwrap());
                    handle
                        .ops
                        .send(Op::Approval {
                            request_id,
                            decision: Decision::Deny { comment: None },
                        })
                        .unwrap();
                }
                Event::TurnCompleted { .. } => break,
                Event::Error { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
        session.close().await;
        assert_eq!(questions.len(), 2, "{questions:?}");
        assert!(questions[0].contains("first"));
        assert!(questions[1].contains("second"));
        server.verify();
    }
}
