//! The debug log of a sign-in. In a program of its own: tests that run beside it without a subscriber
//! would turn the events off for it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod sign_in;

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use naparnik_core::tool::ToolOutcome;
use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript};
use sign_in::{echo, server, sign_in, start};

/// Writes every field of every event down, at every level.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<String>>);

impl tracing::field::Visit for Written {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let _ = writeln!(self.0.lock().unwrap(), "{field}={value:?}");
    }
}

impl tracing::Subscriber for Written {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        span.record(&mut self.clone());
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>) {
        values.record(&mut self.clone());
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut self.clone());
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Neither the debug log nor what is shown has a token in it.
#[tokio::test]
async fn no_token_is_written_to_the_debug_log() {
    let written = Written::default();
    tracing::subscriber::set_global_default(written.clone()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    site.expire_access();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    site.revoke();
    let out = echo(&manager).await;
    let log = written.0.lock().unwrap().clone();
    assert!(log.contains("discovery url"), "the log is not read: {log}");
    let shown = format!("{:?} {out:?}", manager.status());
    for secret in ["fake-access", "fake-refresh", "fake-id-token"] {
        assert!(!log.contains(secret), "{secret}: {log}");
        assert!(!shown.contains(secret), "{secret}: {shown}");
    }
}
