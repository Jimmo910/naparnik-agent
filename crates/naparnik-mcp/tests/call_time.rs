//! A tool call and the sign-in check following a refusal share one deadline.

#[cfg(test)]
mod sign_in;

use std::time::Duration;

use naparnik_core::tool::ToolOutcome;
use naparnik_testkit::oauth::{Challenge, Metadata, OAuthMcpServer, OAuthScript};
use sign_in::{echo, server, sign_in, start};

#[tokio::test]
async fn a_refused_call_does_not_wait_past_its_deadline_for_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript {
        protected: &["tools/call"],
        challenge: Challenge::Plain,
        metadata: Metadata::Stalled,
        ..OAuthScript::default()
    })
    .await
    .unwrap();
    let mut config = server("demo", &site.url, None);
    config.tool_timeout = Duration::from_secs(1);
    let manager = start(config, tmp.path()).await;

    let out = tokio::time::timeout(Duration::from_secs(5), echo(&manager))
        .await
        .expect("the call kept waiting for metadata");
    assert_eq!(site.refusals(), 1);
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    assert!(out.text.contains("call failed"), "{}", out.text);

    site.script(|script| script.metadata = Metadata::Published);
    sign_in(&manager).await.unwrap();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    manager.shutdown().await;
}
