//! Signing in to an MCP server (OAuth) against the scripted server; the browser is a hook that opens
//! the address and goes where it is sent.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod sign_in;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use naparnik_core::config::{EnvTemplate, McpSource, McpTransport};
use naparnik_core::tool::ToolOutcome;
use naparnik_mcp::{McpManager, McpServerState, SignedIn};
use naparnik_testkit::mcp::McpHttpServer;
use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript, answer_of_the_user, get};
use sign_in::{call, echo, prepare, server, sign_in, sign_in_with, start};

fn error_of(result: Result<SignedIn, String>) -> String {
    result.err().expect("the sign-in went through")
}

fn state(manager: &McpManager) -> McpServerState {
    manager.status()[0].state.clone()
}

fn needs_sign_in() -> McpServerState {
    McpServerState::NeedsSignIn("demo".to_owned())
}

/// The stored sign-ins, by file name.
fn stored(dir: &Path) -> BTreeMap<String, String> {
    let Ok(files) = std::fs::read_dir(dir.join("mcp-auth")) else {
        return BTreeMap::new();
    };
    files
        .map(|file| file.unwrap())
        .filter(|file| file.path().extension().is_some_and(|e| e == "json"))
        .map(|file| {
            let content = std::fs::read_to_string(file.path()).unwrap();
            (file.file_name().into_string().unwrap(), content)
        })
        .collect()
}

fn count(server: &OAuthMcpServer, line: &str) -> usize {
    server.log.lines().iter().filter(|l| *l == line).count()
}

#[tokio::test]
async fn a_401_at_the_start_leads_to_a_sign_in_and_a_working_tool() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&manager), needs_sign_in());
    assert!(manager.tools().is_empty());
    let shown = state(&manager).describe();
    assert!(shown.contains("/mcp login demo"), "{shown}");
    assert_eq!(count(&site, "register"), 0, "nothing starts by itself");

    let signed_in = sign_in(&manager).await.unwrap();
    assert!(signed_in.warnings.is_empty(), "{:?}", signed_in.warnings);
    assert_eq!(signed_in.tools.len(), 11);
    assert_eq!(state(&manager), McpServerState::Running);
    let out = echo(&manager).await;
    assert_eq!((out.status, out.text.as_str()), (ToolOutcome::Ok, "привет"));
    manager.shutdown().await;

    // The next session signs in to nothing: the stored tokens do.
    let next = start(server("other-name", &site.url, None), tmp.path()).await;
    assert_eq!(state(&next), McpServerState::Running);
    assert_eq!(count(&site, "register"), 1);
    next.shutdown().await;
}

#[tokio::test]
async fn an_expired_token_is_refreshed_without_the_user() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    // The server says it is over.
    site.expire_access();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    assert_eq!(count(&site, "token refresh_token"), 1);
    manager.shutdown().await;

    // The clock says it: these are over at once.
    site.script(|script| script.expires_in = 0);
    site.expire_access();
    let next = start(server("demo", &site.url, None), tmp.path()).await;
    let before = count(&site, "token refresh_token");
    assert_eq!(echo(&next).await.status, ToolOutcome::Ok);
    assert!(count(&site, "token refresh_token") > before);
    next.shutdown().await;
}

#[tokio::test]
async fn a_rejected_refresh_asks_for_a_sign_in_and_removes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let before = stored(tmp.path());
    assert_eq!(before.len(), 1);
    site.revoke();
    let out = echo(&manager).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("/mcp login demo"), "{}", out.text);
    assert_eq!(state(&manager), needs_sign_in());
    assert_eq!(stored(tmp.path()), before);
    let again = echo(&manager).await;
    assert!(again.text.contains("/mcp login demo"), "{}", again.text);

    let next = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&next), needs_sign_in());
    assert_eq!(stored(tmp.path()), before);

    sign_in(&manager).await.unwrap();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    manager.shutdown().await;
}

#[tokio::test]
async fn the_user_may_say_no() {
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        refuse: true,
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let error = error_of(sign_in(&manager).await);
    assert!(error.contains("access_denied"), "{error}");
    assert!(!error.contains('\u{1b}'), "{error:?}");
    assert_eq!(state(&manager), needs_sign_in());
    assert!(stored(tmp.path()).is_empty());
}

#[tokio::test]
async fn a_foreign_state_does_not_finish_the_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let pages = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&pages);
    let signed_in = sign_in_with(&manager, |address| async move {
        let good = answer_of_the_user(&address).await.unwrap();
        let (base, _) = good.split_once('?').unwrap();
        for foreign in ["?code=evil&state=foreign", "?code=evil", ""] {
            let page = get(&format!("{base}{foreign}")).await.unwrap();
            seen.lock().unwrap().push(page);
        }
        get(&good).await.unwrap();
    });
    assert!(signed_in.await.is_ok());
    let pages = pages.lock().unwrap();
    assert_eq!(pages.len(), 3);
    assert!(pages.iter().all(|page| page.starts_with("HTTP/1.1 400")));
    assert_eq!(count(&site, "token authorization_code"), 1);
}

/// The token is for the origin it was issued for: a redirect to another one is not followed with it.
#[tokio::test]
async fn a_redirect_to_another_origin_gets_no_token() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let other = McpHttpServer::start().await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let elsewhere = other.url.clone();
    site.script(|script| script.moved_to = Some(elsewhere));
    let out = echo(&manager).await;
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    let next = start(server("demo", &site.url, None), tmp.path()).await;
    assert_ne!(state(&next), McpServerState::Running);
    let sent = site.log.lines();
    assert!(sent.iter().any(|l| l.starts_with("mcp Bearer fake-access")));
    assert_eq!(other.log.lines(), Vec::<String>::new());
}

/// The tokens go only to `https` addresses or this computer.
#[tokio::test]
async fn an_unsafe_address_of_the_authorization_server_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        token_endpoint: Some("http://example.com/token".to_owned()),
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let error = error_of(sign_in(&manager).await);
    assert!(error.contains("http://example.com/token"), "{error}");
    assert_eq!(count(&site, "register"), 0);
}

/// Without metadata `login` refuses, and what is stored stays: the server may only be broken.
#[tokio::test]
async fn a_server_without_oauth_is_refused_and_erases_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let before = stored(tmp.path());
    site.script(|script| script.metadata = false);
    let error = error_of(sign_in(&manager).await);
    assert!(error.contains("не поддерживает вход"), "{error}");
    let next = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&next), needs_sign_in());
    assert_eq!(stored(tmp.path()), before);

    site.script(|script| script.metadata = true);
    let healed = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&healed), McpServerState::Running);
}

#[tokio::test]
async fn servers_with_one_name_do_not_share_a_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let own = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let foreign = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &own.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let project = start(server("demo", &foreign.url, None), tmp.path()).await;
    assert_eq!(state(&project), needs_sign_in());
    let sent = foreign.log.lines();
    assert!(sent.iter().all(|line| line == "mcp none"), "{sent:?}");
    sign_in(&project).await.unwrap();
    assert_eq!(stored(tmp.path()).len(), 2);
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    assert_eq!(echo(&project).await.status, ToolOutcome::Ok);
}

#[tokio::test]
async fn a_server_that_registers_nobody_needs_a_client_id_in_the_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        registration: false,
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let error = error_of(sign_in(&manager).await);
    assert!(error.contains("oauth_client_id"), "{error}");

    let manager = start(server("demo", &site.url, Some("own-id")), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    assert_eq!(count(&site, "authorize own-id"), 1);
    site.expire_access();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
}

#[tokio::test]
async fn logout_forgets_the_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(manager.sign_out("demo").await, Ok(false));
    let echo_tool = {
        let signed_in = sign_in(&manager).await.unwrap();
        let mut tools = signed_in.tools.into_iter();
        tools.find(|t| t.spec().name == "mcp__demo__echo").unwrap()
    };
    assert_eq!(manager.sign_out("demo").await, Ok(true));
    assert!(stored(tmp.path()).is_empty());
    assert_eq!(state(&manager), needs_sign_in());
    let out = call(&echo_tool).await;
    assert!(out.text.contains("/mcp login demo"), "{}", out.text);
    // The tool of the running session works again after the next sign-in.
    sign_in(&manager).await.unwrap();
    assert_eq!(call(&echo_tool).await.status, ToolOutcome::Ok);
}

#[tokio::test]
async fn a_sign_in_that_is_given_up_stores_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let (tell, address) = tokio::sync::oneshot::channel();
    let opened = |address: &str| drop(tell.send(address.to_owned()));
    let address = tokio::select! {
        _ = manager.sign_in("demo", opened) => None,
        address = address => address.ok(),
    };
    // The listener is gone with it.
    let back = answer_of_the_user(&address.unwrap()).await.unwrap();
    assert!(get(&back).await.is_err());
    assert!(stored(tmp.path()).is_empty());
    assert_eq!(count(&site, "token authorization_code"), 0);
}

#[tokio::test]
async fn who_cannot_be_signed_in_to_is_said() {
    let tmp = tempfile::tempdir().unwrap();
    let plain = prepare(server("demo", "http://example.com/mcp", None), tmp.path());
    assert!(error_of(sign_in(&plain).await).contains("https"));
    let mut off = server("demo", "https://example.com/mcp", None);
    off.enabled = false;
    let off = prepare(off, tmp.path());
    assert!(error_of(sign_in(&off).await).contains("enabled = false"));
    let mut of_project = server("demo", "https://example.com/mcp", None);
    of_project.source = McpSource::Project;
    let of_project = prepare(of_project, tmp.path());
    assert!(error_of(sign_in(&of_project).await).contains("нет доверия"));

    let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
    let mut keyed = server("demo", &site.url, None);
    if let McpTransport::Http { headers, .. } = &mut keyed.transport {
        let key = EnvTemplate::new("Bearer wrong-key");
        headers.insert("authorization".to_owned(), key);
    }
    let keyed = start(keyed, tmp.path()).await;
    assert!(matches!(state(&keyed), McpServerState::Failed(_)));
    assert!(error_of(sign_in(&keyed).await).contains("Authorization"));
    let unknown = keyed.sign_in("nobody", |_| ()).await;
    assert!(error_of(unknown).contains("нет сервера"));
}
