//! The log of a sign-in. In a program of its own: tests that run beside it without a subscriber would
//! turn the events off for it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod sign_in;

use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use naparnik_core::tool::ToolOutcome;
use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript, Registration};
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

/// Whoever writes a log one day finds no code, verifier, token or client secret in it, nor is one shown,
/// also when the server quotes them in its errors. `rmcp` has the code in a debug event: the program is
/// built without those (`max_level_info` in this crate's manifest).
#[tokio::test]
async fn no_secret_of_a_sign_in_gets_to_the_log() {
    let written = Written::default();
    tracing::subscriber::set_global_default(written.clone()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        registration: Registration::WithSecret,
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let first = sign_in(&manager).await.unwrap();
    site.expire_access();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    // A refresh and a sign-in that are refused.
    site.expire_access();
    site.script(|script| script.quoting = true);
    let out = echo(&manager).await;
    assert_eq!(out.status, ToolOutcome::Error);
    let again = sign_in(&manager).await;
    assert!(again.is_err());

    let log = written.0.lock().unwrap().clone();
    assert!(
        log.contains("Service started as client"),
        "the log is not read: {log}"
    );
    let shown = format!("{:?} {out:?} {first:?} {again:?}", manager.status());
    assert!(shown.contains("***"), "nothing was quoted: {shown}");
    let secrets = site.secrets();
    let kinds = ["fake-code", "fake-access", "fake-refresh", "fake-secret"];
    for kind in kinds {
        assert!(secrets.iter().any(|s| s.starts_with(kind)), "{secrets:?}");
    }
    let verifier = secrets.iter().any(|s| !s.starts_with("fake-"));
    assert!(verifier, "{secrets:?}");
    for secret in secrets.iter().map(String::as_str).chain(["fake-id-token"]) {
        assert!(!log.contains(secret), "{secret}: {log}");
        assert!(!shown.contains(secret), "{secret}: {shown}");
    }
}
