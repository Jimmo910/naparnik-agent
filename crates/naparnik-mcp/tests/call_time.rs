//! Errors of HTTP calls when the reply or the sign-in metadata never arrive.

#[cfg(test)]
mod sign_in;

use std::time::Duration;

use naparnik_core::tool::ToolOutcome;
use naparnik_testkit::mcp::McpHttpServer;
use naparnik_testkit::oauth::{Answers, Challenge, Metadata, OAuthMcpServer, OAuthScript};
use sign_in::{echo, server, sign_in, start};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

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

/// Pass the handshake both ways. Once the call begins, pass only requests. Dropping this future
/// closes all connections, including the POST whose reply the client is waiting for.
async fn relay(
    listener: TcpListener,
    upstream: &str,
    hold: &CancellationToken,
) -> std::io::Result<()> {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        let (mut client, _) = listener.accept().await?;
        let mut server = TcpStream::connect(upstream).await?;
        let hold = hold.clone();
        connections.spawn(async move {
            tokio::select! {
                biased;
                () = hold.cancelled() => {
                    let _ = tokio::io::copy(&mut client, &mut server).await;
                }
                _ = tokio::io::copy_bidirectional(&mut client, &mut server) => {}
            }
        });
    }
}

#[tokio::test]
async fn a_lost_http_reply_leaves_the_call_outcome_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let site = McpHttpServer::start().await.unwrap();
    let upstream = site.url.strip_prefix("http://").unwrap();
    let upstream = upstream.strip_suffix("/mcp").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let hold = CancellationToken::new();
    let disconnect = async {
        tokio::select! {
            result = relay(listener, upstream, &hold) => result.unwrap(),
            () = async {
                while !site.log.lines().iter().any(|line| line == "call echo") {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {}
        }
    };
    let call = async {
        let manager = start(server("demo", &url, None), tmp.path()).await;
        hold.cancel();
        let out = echo(&manager).await;
        manager.shutdown().await;
        out
    };
    let (out, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(call, disconnect)
    })
    .await
    .unwrap();
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    assert!(out.text.contains("unknown"), "{}", out.text);
    assert!(out.display.unwrap().contains("неизвестно"));
    let log = site.log.lines();
    assert_eq!(log.iter().filter(|l| *l == "call echo").count(), 1);
}

#[tokio::test]
async fn http_error_answers_keep_their_status_even_when_the_outcome_is_uncertain() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript {
        protected: &["tools/call"],
        ..OAuthScript::default()
    })
    .await
    .unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    for status in [400, 403, 429, 502, 504] {
        site.script(|script| script.answers = Answers::Broken(status, String::new()));
        let out = echo(&manager).await;
        let code = format!("HTTP {status}");
        assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
        assert!(out.text.contains(&code), "{}", out.text);
        assert!(!out.text.contains("lost the connection"), "{}", out.text);
        assert_eq!(out.text.contains("unknown"), status >= 500, "{}", out.text);
        if status < 500 {
            assert!(out.text.contains("call failed"), "{}", out.text);
        } else {
            let screen = out.display.unwrap();
            assert!(screen.contains(&code), "{screen}");
            assert!(screen.contains("неизвестно"), "{screen}");
            assert!(!screen.contains("прервалась"), "{screen}");
        }
    }
    site.script(|script| script.answers = Answers::Normally);
    manager.shutdown().await;
}

#[tokio::test]
async fn a_refusal_without_sign_in_support_is_still_an_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript {
        protected: &["tools/call"],
        challenge: Challenge::Missing,
        metadata: Metadata::Missing,
        ..OAuthScript::default()
    })
    .await
    .unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let out = echo(&manager).await;
    assert_eq!(site.refusals(), 1);
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("401"), "{}", out.text);
    assert!(!out.text.contains("unknown"), "{}", out.text);
    manager.shutdown().await;
}
