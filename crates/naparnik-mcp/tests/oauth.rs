//! Signing in to an MCP server (OAuth) against the scripted server; the browser is a hook that opens
//! the address and goes where it is sent.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod sign_in;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use naparnik_core::config::{EnvTemplate, McpSource, McpTransport};
use naparnik_core::tool::{MCP_RESOURCE_TOOL, Tool, ToolContext, ToolOutcome, ToolRegistry};
use naparnik_mcp::{McpManager, McpServerState, SignInError, SignedIn, SignedOut};
use naparnik_testkit::mcp::McpScript;
use naparnik_testkit::mcp::offers::SLOW_RESOURCE;
use naparnik_testkit::oauth::{
    Answers, Challenge, Metadata, OAuthMcpServer, OAuthScript, Refresh, Registration,
    answer_of_the_user, browse, get,
};
use serde_json::json;
use sign_in::{call, echo, echo_tool, prepare, prepare_all, server, sign_in, sign_in_with, start};

fn error_of(result: Result<SignedIn, SignInError>) -> String {
    match result.expect_err("the sign-in went through") {
        SignInError::Failed(why) => why,
        SignInError::Cancelled => "cancelled".to_owned(),
    }
}

async fn site() -> OAuthMcpServer {
    OAuthMcpServer::start(OAuthScript::default()).await.unwrap()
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

/// The stored tokens are over by the clock from now on: the next request needs a new one first. The tokens
/// that come after them are good, so no request takes the token from another one.
fn age_tokens(dir: &Path) {
    for (name, content) in stored(dir) {
        let mut record: serde_json::Value = serde_json::from_str(&content).unwrap();
        let received = &mut record["credentials"]["token_received_at"];
        assert!(received.is_u64(), "{name}");
        *received = json!(1);
        // In one step, as the program does it: a connection may be reading.
        let new = dir.join("aged");
        std::fs::write(&new, record.to_string()).unwrap();
        std::fs::rename(&new, dir.join("mcp-auth").join(name)).unwrap();
    }
}

fn count(server: &OAuthMcpServer, line: &str) -> usize {
    server.log.lines().iter().filter(|l| *l == line).count()
}

/// How many requests have come to the MCP server itself.
fn asked(server: &OAuthMcpServer) -> usize {
    let lines = server.log.lines();
    lines.iter().filter(|line| line.starts_with("mcp ")).count()
}

/// Waits until `seen` says so. After 60 seconds it fails and names what was `awaited` and the requests
/// `site` has got: a defect or a very slow computer ends in a message, not in a test that hangs.
async fn wait_for(site: &OAuthMcpServer, awaited: &str, seen: impl Fn() -> bool) {
    let waiting = async {
        while !seen() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(60), waiting).await;
    let log = site.log.lines();
    assert!(ended.is_ok(), "no {awaited} after 60 s; seen: {log:?}");
}

#[tokio::test]
async fn a_401_at_the_start_leads_to_a_sign_in_and_a_working_tool() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&manager), needs_sign_in());
    assert!(manager.tools().is_empty());
    let shown = state(&manager).describe();
    assert!(shown.contains("/mcp login demo"), "{shown}");
    assert_eq!(count(&site, "register"), 0, "nothing starts by itself");

    let signed_in = sign_in(&manager).await.unwrap();
    assert!(signed_in.warnings.is_empty(), "{:?}", signed_in.warnings);
    assert_eq!(signed_in.connected, Ok(11));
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

/// The program is registered once: a sign-in in another session leaves the connections of this one
/// working, also after the tokens it took over are over.
#[tokio::test]
async fn one_client_serves_every_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let one = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&one).await.unwrap();
    let other = start(server("demo", &site.url, None), tmp.path()).await;
    // Neither a sign-in the user refuses nor one that goes well needs a new client.
    site.script(|script| script.refuse = true);
    assert!(error_of(sign_in(&other).await).contains("access_denied"));
    site.script(|script| script.refuse = false);
    sign_in(&other).await.unwrap();
    assert_eq!(count(&site, "register"), 1);
    assert_eq!(count(&site, "authorize fake-client-1"), 3);
    for _ in 0..2 {
        site.expire_access();
        assert_eq!(echo(&one).await.status, ToolOutcome::Ok);
        assert_eq!(echo(&other).await.status, ToolOutcome::Ok);
    }
    assert_eq!(state(&one), McpServerState::Running);
}

/// A server that has lost its clients: the sign-in registers a new one and goes through the browser once
/// more, and a session with the old client takes the new sign-in from the disk.
#[tokio::test]
async fn a_client_the_server_has_forgotten_is_registered_anew() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let one = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&one).await.unwrap();
    let other = start(server("demo", &site.url, None), tmp.path()).await;
    site.forget_clients();
    sign_in(&other).await.unwrap();
    assert_eq!(count(&site, "register"), 2);
    assert_eq!(count(&site, "authorize fake-client-1"), 2);
    assert_eq!(count(&site, "authorize fake-client-2"), 1);
    site.expire_access();
    assert_eq!(echo(&one).await.status, ToolOutcome::Ok);
    assert_eq!(state(&one), McpServerState::Running);

    // The refresh finds it out: the next sign-in does not try the old client in the browser.
    site.forget_clients();
    site.expire_access();
    let out = echo(&one).await;
    assert!(out.text.contains("/mcp login demo"), "{}", out.text);
    assert_eq!(state(&one), needs_sign_in());
    sign_in(&one).await.unwrap();
    assert_eq!(count(&site, "authorize fake-client-2"), 1);
    assert_eq!(count(&site, "authorize fake-client-3"), 1);
}

/// The server refuses the client only when it is given the code, and the user gives up the second page:
/// the next sign-in does not begin with that client again.
#[tokio::test]
async fn a_client_refused_at_the_exchange_is_not_tried_again() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    site.forget_clients();
    let (second_page, seen) = tokio::sync::oneshot::channel();
    let mut second_page = Some(second_page);
    let mut pages = 0;
    let opened = |address: &str| {
        pages += 1;
        if pages == 1 {
            let address = address.to_owned();
            drop(tokio::spawn(async move { browse(&address).await }));
        } else if let Some(second_page) = second_page.take() {
            let _ = second_page.send(());
        }
    };
    let cancel = async { drop(seen.await) };
    let end = manager.sign_in("demo", opened, cancel).await;
    assert_eq!(end.unwrap_err(), SignInError::Cancelled);
    assert_eq!(count(&site, "authorize fake-client-1"), 2);

    sign_in(&manager).await.unwrap();
    assert_eq!(count(&site, "authorize fake-client-1"), 2);
}

/// The way from the terminal into a running session: with `/mcp`, or with a call that has begun.
#[tokio::test]
async fn a_sign_in_made_elsewhere_is_picked_up_from_the_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let session = start(server("demo", &site.url, None), tmp.path()).await;
    let terminal = || prepare(server("demo", &site.url, None), tmp.path());
    session.pick_up_sign_ins().await;
    assert_eq!(state(&session), needs_sign_in());
    sign_in(&terminal()).await.unwrap();
    session.pick_up_sign_ins().await;
    assert_eq!(state(&session), McpServerState::Running);
    assert_eq!(session.tools().len(), 11);

    site.revoke();
    let begun = echo_tool(&session);
    let out = call(&begun).await;
    assert!(out.text.contains("/mcp login demo"), "{}", out.text);
    sign_in(&terminal()).await.unwrap();
    assert_eq!(call(&begun).await.status, ToolOutcome::Ok);
    assert_eq!(state(&session), McpServerState::Running);
    assert_eq!(count(&site, "authorize fake-client-1"), 2);
}

/// A session whose server refused its old sign-in, while the user has made a new one in a terminal, and
/// the server is `answers` from now on; with a tool from before the refusal.
async fn with_a_new_sign_in(
    site: &OAuthMcpServer,
    dir: &Path,
    answers: Answers,
) -> (McpManager, Arc<dyn Tool>) {
    let mut config = server("demo", &site.url, None);
    config.startup_timeout = Duration::from_secs(3);
    let session = start(config.clone(), dir).await;
    sign_in(&session).await.unwrap();
    site.revoke();
    let begun = echo_tool(&session);
    assert_eq!(call(&begun).await.status, ToolOutcome::Error);
    assert_eq!(state(&session), needs_sign_in());
    sign_in(&prepare(config, dir)).await.unwrap();
    site.script(|script| script.answers = answers);
    (session, begun)
}

/// The first connection with a sign-in made elsewhere is interrupted: the sign-in is not lost, the next
/// call or `/mcp` connects.
#[tokio::test]
async fn an_interrupted_pick_up_is_made_again() {
    for (interrupted, again) in [("call", "/mcp"), ("/mcp", "call"), ("/mcp", "/mcp")] {
        let tmp = tempfile::tempdir().unwrap();
        let site = site().await;
        let (session, begun) = with_a_new_sign_in(&site, tmp.path(), Answers::Stalled).await;
        let attempt = async |by: &str| match by {
            "call" => drop(call(&begun).await),
            _ => session.pick_up_sign_ins().await,
        };
        let asked = site.log.lines().len();
        tokio::select! {
            () = attempt(interrupted) => panic!("the server is silent"),
            () = async {
                while site.log.lines().len() == asked {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {}
        }
        assert_eq!(state(&session), McpServerState::Disconnected);
        site.script(|script| script.answers = Answers::Normally);
        attempt(again).await;
        assert_eq!(state(&session), McpServerState::Running, "{again}");
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    }
}

/// The same when it times out or the server fails for a while, also several times. The tools are offered
/// again meanwhile: there is a sign-in, and a call connects.
#[tokio::test]
async fn a_failed_pick_up_is_made_again() {
    let broken = Answers::Broken(503, "busy".to_owned());
    for (answers, again) in [
        (Answers::Stalled, "call"),
        (Answers::Stalled, "/mcp"),
        (broken.clone(), "call"),
        (broken, "/mcp"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let site = site().await;
        let (session, _) = with_a_new_sign_in(&site, tmp.path(), answers).await;
        let failed = || matches!(state(&session), McpServerState::Failed(_));
        session.pick_up_sign_ins().await;
        assert!(failed(), "{:?}", state(&session));
        assert_eq!(echo(&session).await.status, ToolOutcome::Error);
        assert!(failed(), "{:?}", state(&session));
        site.script(|script| script.answers = Answers::Normally);
        if again == "/mcp" {
            session.pick_up_sign_ins().await;
            assert_eq!(state(&session), McpServerState::Running);
        }
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok, "{again}");
        assert_eq!(state(&session), McpServerState::Running);
    }
}

/// A reading that the server refuses for the old sign-in is made again with the one stored meanwhile, and
/// the connection for that has no time of its own.
#[tokio::test]
async fn a_reading_with_a_new_sign_in_keeps_to_its_time() {
    let tmp = tempfile::tempdir().unwrap();
    let offers = McpScript {
        offers: Some(0),
        ..McpScript::default()
    };
    let script = OAuthScript {
        tools: offers,
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let mut config = server("demo", &site.url, None);
    config.tool_timeout = Duration::from_secs(5);
    let session = start(config.clone(), tmp.path()).await;
    let read = async || {
        let tools = session.tools();
        let mut readers = tools.iter().filter(|t| t.spec().name == MCP_RESOURCE_TOOL);
        let args = json!({"server": "demo", "address": "memo://readme"});
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        readers.next().unwrap().run(args, &ctx).await
    };
    sign_in(&session).await.unwrap();
    for (answers, end, then) in [
        (
            Answers::OnlyRefusals,
            ToolOutcome::Timeout,
            McpServerState::Disconnected,
        ),
        (Answers::Normally, ToolOutcome::Ok, McpServerState::Running),
    ] {
        // Of a new client: the session cannot refresh its token, it has to connect anew.
        site.forget_clients();
        sign_in(&prepare(config.clone(), tmp.path())).await.unwrap();
        site.expire_access();
        site.script(|script| script.answers = answers);
        let started = std::time::Instant::now();
        let out = read().await;
        assert_eq!(out.status, end, "{}", out.text);
        // The start timeout is 30 seconds.
        assert!(started.elapsed() < Duration::from_secs(15));
        assert_eq!(state(&session), then);
        site.script(|script| script.answers = Answers::Normally);
        assert_eq!(read().await.status, ToolOutcome::Ok);
    }
}

#[tokio::test]
async fn the_servers_of_one_address_share_the_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let both = ["another", "demo"].map(|name| server(name, &site.url, None));
    let mut manager = prepare_all(both.into(), tmp.path());
    manager.start_servers().await;
    let states = |manager: &McpManager| -> Vec<_> {
        let running = |s: naparnik_mcp::McpServerStatus| s.state == McpServerState::Running;
        manager.status().into_iter().map(running).collect()
    };
    assert_eq!(states(&manager), [false, false]);
    sign_in(&manager).await.unwrap();
    assert_eq!(states(&manager), [true, true]);
    assert_eq!(manager.tools().len(), 22);
    assert_eq!(manager.sign_out("another").await, Ok(SignedOut::Removed));
    assert_eq!(states(&manager), [false, false]);
}

/// What the model is offered and what `/mcp` counts is what the server said last.
#[tokio::test]
async fn a_sign_in_replaces_the_tools_as_a_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let offers = |tools: &[(&str, &str)]| {
        let tool = |(name, kind): &(&str, &str)| {
            let schema = json!({"type": "object", "title": kind});
            let schema = Arc::new(schema.as_object().unwrap().clone());
            rmcp::model::Tool::new((*name).to_owned(), "d", schema)
        };
        let tools = McpScript {
            tools: Some(tools.iter().map(tool).collect()),
            ..McpScript::default()
        };
        site.script(|script| script.tools = tools);
    };
    offers(&[("a", "old"), ("b", "old")]);
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let mut registry = ToolRegistry::new();
    registry.share(manager.shared_tools());
    let of_the_engine = registry.clone();
    let agree = |names: &[&str]| {
        assert_eq!(of_the_engine.names(), names);
        assert_eq!(manager.status()[0].tool_count, names.len());
    };
    sign_in(&manager).await.unwrap();
    agree(&["mcp__demo__a", "mcp__demo__b"]);

    offers(&[("b", "new"), ("c", "new")]);
    assert_eq!(sign_in(&manager).await.unwrap().connected, Ok(2));
    agree(&["mcp__demo__b", "mcp__demo__c"]);
    let changed = of_the_engine.get("mcp__demo__b").unwrap().spec();
    assert_eq!(changed.parameters["title"], "new");

    offers(&[]);
    assert_eq!(sign_in(&manager).await.unwrap().connected, Ok(0));
    agree(&[]);
}

#[tokio::test]
async fn an_expired_token_is_refreshed_without_the_user() {
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        registration: Registration::WithSecret,
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    // The server says it is over.
    site.expire_access();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    assert_eq!(count(&site, "token refresh_token"), 1);
    manager.shutdown().await;

    // The clock says it, at the start of a session and within it.
    let before = count(&site, "token refresh_token");
    age_tokens(tmp.path());
    let next = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&next), McpServerState::Running);
    assert_eq!(count(&site, "token refresh_token"), before + 1);
    age_tokens(tmp.path());
    assert_eq!(echo(&next).await.status, ToolOutcome::Ok);
    assert_eq!(count(&site, "token refresh_token"), before + 2);
    next.shutdown().await;
}

#[tokio::test]
async fn a_401_without_a_challenge_refreshes_the_token_once() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap().connected.unwrap();
    site.script(|script| script.challenge = Challenge::Missing);
    site.expire_access();
    let out = echo(&manager).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert_eq!(count(&site, "token refresh_token"), 1);
    assert_eq!(state(&manager), McpServerState::Running);
    manager.shutdown().await;
}

#[tokio::test]
async fn a_rejected_refresh_asks_for_a_sign_in_and_removes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let before = stored(tmp.path());
    assert_eq!(before.len(), 1);
    site.revoke();
    let begun = echo_tool(&manager);
    let out = call(&begun).await;
    assert_eq!(out.status, ToolOutcome::Error);
    assert!(out.text.contains("/mcp login demo"), "{}", out.text);
    assert_eq!(state(&manager), needs_sign_in());
    assert_eq!(stored(tmp.path()), before);
    let again = call(&begun).await;
    assert!(again.text.contains("/mcp login demo"), "{}", again.text);

    let next = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&next), needs_sign_in());
    assert_eq!(stored(tmp.path()), before);

    sign_in(&manager).await.unwrap();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    // The same from a server that does not say how to sign in.
    site.script(|script| script.challenge = Challenge::Missing);
    site.revoke();
    let out = echo(&manager).await;
    assert!(out.text.contains("/mcp login demo"), "{}", out.text);
    assert_eq!(state(&manager), needs_sign_in());
    manager.shutdown().await;
}

/// `text` is one line that says that the sign-in was not renewed, why and what helps, in our words.
fn assert_not_renewed(text: &str, begin: &str, why: &str) {
    for part in [begin, why, "/mcp login demo"] {
        assert!(text.contains(part), "no {part}: {text}");
    }
    for inner in ["rmcp", "Transport", "OAuth token refresh", "\n", "\u{1b}"] {
        assert!(!text.contains(inner), "{inner:?}: {text}");
    }
}

/// The authorization server fails for a while: the sign-in stays, the call says what happened, and each
/// call asks once more until the server is well again.
#[tokio::test]
async fn a_refresh_that_fails_for_now_is_tried_by_the_next_call() {
    let later = "try again \\x1b[31mlater";
    let internal = format!("HTTP 500: server_error: {later}");
    let busy = format!("HTTP 503: temporarily_unavailable: {later}");
    for (refresh, screen, model) in [
        (Refresh::Fails(500, "server_error"), &*internal, &*internal),
        (Refresh::Fails(503, "temporarily_unavailable"), &busy, &busy),
        // The status says that it passes: neither the sign-in nor the client is refused.
        (
            Refresh::Fails(503, "invalid_client"),
            "HTTP 503: invalid_client",
            "HTTP 503: invalid_client",
        ),
        (
            Refresh::Fails(429, "invalid_grant"),
            "HTTP 429: invalid_grant",
            "HTTP 429: invalid_grant",
        ),
        (
            Refresh::Dropped,
            "нет связи с сервером авторизации",
            "no connection to the authorization server",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (site, manager) = with_offers(tmp.path()).await;
        let before = stored(tmp.path());
        site.expire_access();
        site.script(|script| script.refresh = refresh);
        for times in 1..=5 {
            let out = echo(&manager).await;
            assert_eq!(out.status, ToolOutcome::Error);
            assert_not_renewed(&out.text, "could not be renewed", model);
            let shown = out.display.unwrap();
            assert_not_renewed(&shown, "сервер MCP demo: не удалось обновить вход", screen);
            if refresh != Refresh::Dropped {
                assert_eq!(count(&site, "token refresh_token"), times);
            }
        }
        let read = manager.offers().attach("@demo:memo://readme", 1000).await;
        assert!(read.text.contains("could not be renewed"), "{read:?}");
        assert_eq!(count(&site, "call echo"), 0);
        assert_eq!(state(&manager), McpServerState::Running);
        assert_eq!(stored(tmp.path()), before);

        site.script(|script| script.refresh = Refresh::Normally);
        assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    }
}

/// The same when a session starts with a token that is over: `/mcp` connects later, without a sign-in. A
/// start that was given up while it waited for the token leaves the server alone when the token comes.
#[tokio::test]
async fn a_start_without_a_fresh_token_is_made_again() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let mut config = server("demo", &site.url, None);
    let first = start(config.clone(), tmp.path()).await;
    sign_in(&first).await.unwrap();
    first.shutdown().await;
    for (refresh, silent, why) in [
        (Refresh::Fails(500, "server_error"), false, "HTTP 500"),
        (Refresh::Dropped, false, "нет связи"),
        (Refresh::Normally, true, "не ответил вовремя"),
    ] {
        if silent {
            // Its end is waited for twice, within the 30 seconds the request for the token has.
            config.startup_timeout = Duration::from_secs(8);
        }
        age_tokens(tmp.path());
        let before = stored(tmp.path());
        site.script(|script| {
            script.refresh = refresh;
            script.tokens_wait = silent;
        });
        let session = start(config.clone(), tmp.path()).await;
        let McpServerState::Failed(shown) = state(&session) else {
            panic!("{:?}", state(&session));
        };
        assert_not_renewed(&shown, "не удалось обновить вход", why);
        assert_eq!(stored(tmp.path()), before);
        session.pick_up_sign_ins().await;
        assert!(matches!(state(&session), McpServerState::Failed(_)));

        let (issued, reached) = (site.secrets().len(), asked(&site));
        site.script(|script| {
            script.refresh = Refresh::Normally;
            script.tokens_wait = false;
        });
        if silent {
            let token = || site.secrets().len() > issued;
            wait_for(&site, "new token", token).await;
            settle().await;
            assert_eq!(asked(&site), reached, "a start that was given up goes on");
        }
        session.pick_up_sign_ins().await;
        assert_eq!(state(&session), McpServerState::Running, "{why}");
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
        session.shutdown().await;
    }
    assert_eq!(count(&site, "token authorization_code"), 1);
}

/// A start given up after the handshake, while the request for the stream of events and the list of tools
/// wait for a token, sends nothing when the token comes but the DELETE that ends the session.
#[tokio::test]
async fn a_start_given_up_after_the_handshake_asks_for_no_stream() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let mut config = server("demo", &site.url, None);
    let first = start(config.clone(), tmp.path()).await;
    sign_in(&first).await.unwrap();
    first.shutdown().await;

    let posts = || {
        let lines = site.log.lines();
        let posts = lines.iter().filter(|line| line.starts_with("mcp Bearer "));
        posts.count()
    };
    let before = posts();
    // The server holds the last message of the handshake until it is told otherwise: nobody sends "never".
    site.script(|script| script.together = &["notifications/initialized", "never"]);
    config.startup_timeout = Duration::from_secs(10);
    let handshake = async {
        wait_for(&site, "end of the handshake", || posts() == before + 2).await;
        // The token is over for the program: whatever follows waits for a new one.
        age_tokens(tmp.path());
        site.script(|script| {
            script.tokens_wait = true;
            script.together = &[];
        });
    };
    let (session, ()) = tokio::join!(start(config, tmp.path()), handshake);
    let McpServerState::Failed(shown) = state(&session) else {
        panic!("{:?}", state(&session));
    };
    assert_not_renewed(&shown, "не удалось обновить вход", "не ответил вовремя");

    // The token comes now. The server answers nothing it gets from here on, so the DELETE keeps the tasks
    // of the connection there for the seconds it has.
    let reached = site.log.lines().len();
    site.script(|script| {
        script.answers = Answers::Stalled;
        script.tokens_wait = false;
    });
    let sent = || {
        let mut lines = site.log.lines().split_off(reached);
        lines.retain(|line| line.starts_with("mcp "));
        lines
    };
    let ended = || sent().iter().any(|line| line.starts_with("mcp DELETE "));
    wait_for(&site, "DELETE", ended).await;
    settle().await;
    let sent = sent();
    assert_eq!(sent.len(), 1, "a start that was given up goes on: {sent:?}");
}

#[tokio::test]
async fn a_session_retries_a_failed_start_with_the_stored_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let mut config = server("demo", &site.url, None);
    let first = prepare(config.clone(), tmp.path());
    sign_in(&first).await.unwrap().connected.unwrap();
    first.shutdown().await;

    config.startup_timeout = Duration::from_secs(3);
    for answers in [Answers::Broken(503, "busy".to_owned()), Answers::Stalled] {
        site.script(|script| script.answers = answers);
        let before = stored(tmp.path());
        assert_eq!(before.len(), 1);
        let session = start(config.clone(), tmp.path()).await;
        assert!(matches!(state(&session), McpServerState::Failed(_)));
        assert_eq!(stored(tmp.path()), before);
        assert!(session.tools().is_empty());
        assert!(state(&session).describe().ends_with("/mcp"));

        site.script(|script| script.answers = Answers::Normally);
        session.pick_up_sign_ins().await;
        assert_eq!(state(&session), McpServerState::Running);
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
        session.shutdown().await;
    }
    assert_eq!(count(&site, "token authorization_code"), 1);
}

/// The first request of a session, for the metadata of the sign-in, fails for a while: the sign-in stays,
/// though the token is good, and `/mcp` connects when the server is well again.
#[tokio::test]
async fn a_start_that_cannot_check_the_sign_in_is_made_again() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let mut config = server("demo", &site.url, None);
    let first = start(config.clone(), tmp.path()).await;
    sign_in(&first).await.unwrap();
    first.shutdown().await;
    let before = stored(tmp.path());
    for (metadata, why) in [
        (Metadata::Failing, "HTTP 503"),
        (Metadata::FailingAtLength, "HTTP 503"),
        (Metadata::Dropped, "нет связи"),
        (Metadata::Stalled, "нет ответа"),
    ] {
        if metadata == Metadata::Stalled {
            // Its end is waited for three times.
            config.startup_timeout = Duration::from_secs(5);
        }
        site.script(|script| script.metadata = metadata);
        let session = start(config.clone(), tmp.path()).await;
        for _ in 0..2 {
            let McpServerState::Failed(shown) = state(&session) else {
                panic!("{metadata:?}: {:?}", state(&session));
            };
            let begin = "не удалось проверить сохранённый вход: 127.0.0.1 - ";
            let end = "Вход сохранён. Подключиться снова: /mcp";
            assert_eq!(shown, format!("{begin}{why}. {end}"));
            session.pick_up_sign_ins().await;
        }
        assert!(session.warnings()[0].contains(why));
        assert_eq!(stored(tmp.path()), before);

        site.script(|script| script.metadata = Metadata::Published);
        session.pick_up_sign_ins().await;
        assert_eq!(state(&session), McpServerState::Running, "{metadata:?}");
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
        session.shutdown().await;
    }
    assert_eq!(count(&site, "token authorization_code"), 1);
}

/// A server whose lists come in pages of five, and to which the user has signed in before.
async fn with_pages(dir: &Path) -> OAuthMcpServer {
    let script = OAuthScript {
        tools: McpScript {
            offers: Some(0),
            page_size: Some(5),
            ..McpScript::default()
        },
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let first = start(server("demo", &site.url, None), dir).await;
    sign_in(&first).await.unwrap();
    first.shutdown().await;
    site
}

/// The token is over between two pages of a list and is not renewed: what is said about the list is in
/// our words too, whatever other requests ask for a new token meanwhile.
#[tokio::test]
async fn a_refresh_that_fails_within_a_list_is_explained() {
    let tmp = tempfile::tempdir().unwrap();
    let site = with_pages(tmp.path()).await;
    site.script(|script| {
        script.over_at = Some(("resources/list", 1));
        script.refresh = Refresh::Fails(500, "server_error");
    });
    let session = start(server("demo", &site.url, None), tmp.path()).await;
    session.lists_read().await;
    let notes = session.status()[0].notes.clone();
    let of_resources = notes.iter().find(|note| note.contains("список ресурсов"));
    let of_resources = of_resources.unwrap_or_else(|| panic!("{notes:?}"));
    let begin = "список ресурсов неполный: не удалось обновить вход";
    assert_not_renewed(of_resources, begin, "HTTP 500");
    for text in notes.iter().chain(session.warnings()) {
        assert!(!text.contains("OAuth"), "{text}");
    }
}

/// The new token does not come while the server is asked for its tools, the first request that needs one:
/// that is no failure of the server, and `/mcp` connects when the authorization server is well again.
#[tokio::test]
async fn a_refresh_that_hangs_at_the_list_of_tools_is_made_again() {
    let tmp = tempfile::tempdir().unwrap();
    let site = with_pages(tmp.path()).await;
    let before = stored(tmp.path());
    site.script(|script| {
        script.over_at = Some(("tools/list", 0));
        script.tokens_wait = true;
    });
    let mut config = server("demo", &site.url, None);
    // Used up as a whole: only the refresh is waited for, however slow the computer is before it.
    config.startup_timeout = Duration::from_secs(12);
    let session = start(config, tmp.path()).await;
    let McpServerState::Failed(shown) = state(&session) else {
        panic!("{:?}", state(&session));
    };
    assert_not_renewed(&shown, "не удалось обновить вход", "не ответил вовремя");
    assert!(shown.contains("Подключиться снова: /mcp"), "{shown}");
    assert_eq!(stored(tmp.path()), before);

    // The refresh goes on without the start that began it: the next one takes its token.
    site.script(|script| script.tokens_wait = false);
    session.pick_up_sign_ins().await;
    assert_eq!(state(&session), McpServerState::Running);
    assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    assert_eq!(count(&site, "token refresh_token"), 1);
}

/// A call of `echo` on a task of its own, as the engine makes it.
fn begin_echo(session: &McpManager) -> tokio::task::JoinHandle<naparnik_core::tool::ToolOutput> {
    let echo = echo_tool(session);
    tokio::spawn(async move { call(&echo).await })
}

/// The server has replaced the tokens for a call of `session`, but holds back the answer with the new ones.
async fn begin_renewal(
    site: &OAuthMcpServer,
    session: &McpManager,
) -> tokio::task::JoinHandle<naparnik_core::tool::ToolOutput> {
    site.expire_access();
    site.script(|script| script.refresh = Refresh::HeldBack);
    let begun = begin_echo(session);
    while count(site, "token refresh_token") == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    begun
}

/// Lets whatever goes on come to a standstill. Only a defect needs the time to show: nothing here has to
/// happen within it.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// A call that is stopped (Esc, its time is over) does not take the renewal with it that it has begun: the
/// refresh token is used up by then. Who waits and who comes later goes on with the new token.
#[tokio::test]
async fn a_renewal_outlives_the_call_that_began_it() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let session = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&session).await.unwrap();
    let stopped = begin_renewal(&site, &session).await;
    let waiting = begin_echo(&session);
    stopped.abort();
    assert!(stopped.await.unwrap_err().is_cancelled());
    settle().await;
    site.script(|script| script.refresh = Refresh::Normally);
    let waited = waiting.await.unwrap();
    assert_eq!(waited.status, ToolOutcome::Ok, "{}", waited.text);
    assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    assert_eq!(state(&session), McpServerState::Running);
    assert_eq!(count(&site, "token refresh_token"), 1);
    assert_eq!(count(&site, "token given up"), 0);
}

/// The session ends during a renewal: the new sign-in is stored for the next one.
#[tokio::test]
async fn the_end_of_a_session_stores_a_renewal_under_way() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let session = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&session).await.unwrap();
    let stopped = begin_renewal(&site, &session).await;
    stopped.abort();
    let answered = async {
        settle().await;
        site.script(|script| script.refresh = Refresh::Normally);
    };
    tokio::join!(session.shutdown(), answered);
    drop(session);

    let next = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&next), McpServerState::Running);
    assert_eq!(echo(&next).await.status, ToolOutcome::Ok);
    assert_eq!(count(&site, "token refresh_token"), 1);
}

/// Two programs with one sign-in: while one renews it, the other waits for the new token and takes that.
#[tokio::test]
async fn a_session_waits_for_the_renewal_of_another_one() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let one = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&one).await.unwrap();
    let other = start(server("demo", &site.url, None), tmp.path()).await;
    let first = begin_renewal(&site, &one).await;
    let second = begin_echo(&other);
    settle().await;
    site.script(|script| script.refresh = Refresh::Normally);
    for called in [first, second] {
        let out = called.await.unwrap();
        assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    }
    assert_eq!(state(&one), McpServerState::Running);
    assert_eq!(state(&other), McpServerState::Running);
    assert_eq!(count(&site, "token refresh_token"), 1);
}

/// A sign-in that is over in the middle of any list is over for the server: nothing of it is offered, also
/// what came before, and the state says what helps. So with a 401 that does not say how to sign in.
#[tokio::test]
async fn a_refusal_within_a_list_asks_for_a_sign_in() {
    for (method, pages) in [
        ("tools/list", 1),
        ("resources/list", 1),
        ("resources/templates/list", 0),
        ("prompts/list", 1),
    ] {
        for challenge in [Challenge::Full, Challenge::Missing] {
            let tmp = tempfile::tempdir().unwrap();
            let site = with_pages(tmp.path()).await;
            let before = stored(tmp.path());
            site.script(|script| {
                script.over_at = Some((method, pages));
                script.refresh = Refresh::Fails(400, "invalid_grant");
                script.challenge = challenge;
            });
            let session = start(server("demo", &site.url, None), tmp.path()).await;
            assert_eq!(state(&session), needs_sign_in(), "{method} {challenge:?}");
            assert!(session.tools().is_empty(), "{method} {challenge:?}");
            let offers = session.offers();
            assert!(offers.prompts().is_empty() && offers.resources().is_empty());
            let warnings = session.warnings();
            assert!(warnings[0].contains("/mcp login demo"), "{warnings:?}");
            assert_eq!(stored(tmp.path()), before);

            site.script(|script| script.refresh = Refresh::Normally);
            sign_in(&session).await.unwrap();
            assert_eq!(state(&session), McpServerState::Running);
            assert!(!offers.prompts().is_empty() && !offers.resources().is_empty());
        }
    }
}

/// The lists that are read at the same time.
const LISTS: &[&str] = &["resources/list", "resources/templates/list", "prompts/list"];

/// Several lists are refused at once for a token that is over. It is renewed once for all of them: with more
/// renewals each would end the token of the one before, and the good sign-in would look refused.
#[tokio::test]
async fn lists_refused_at_once_share_one_new_token() {
    let tmp = tempfile::tempdir().unwrap();
    let site = with_pages(tmp.path()).await;
    site.script(|script| {
        script.over_at = Some(("resources/list", 0));
        script.together = LISTS;
    });
    let refused = site.refusals();
    let session = start(server("demo", &site.url, None), tmp.path()).await;
    assert!(site.refusals() - refused >= LISTS.len());
    assert_eq!(state(&session), McpServerState::Running);
    let status = &session.status()[0];
    assert!(status.notes.iter().all(|note| !note.contains("вход")));
    assert_eq!((status.resource_count, status.prompt_count), (7, 6));
    assert_eq!(count(&site, "token refresh_token"), 1);
}

/// A server that lets anybody use its tools and wants a sign-in for its lists: the tools work without one,
/// and the lists are named with what helps.
#[tokio::test]
async fn a_list_that_wants_a_sign_in_takes_no_tools_away() {
    for challenge in [Challenge::Full, Challenge::Missing] {
        let tmp = tempfile::tempdir().unwrap();
        let script = OAuthScript {
            protected: LISTS,
            challenge,
            tools: McpScript {
                offers: Some(0),
                ..McpScript::default()
            },
            ..OAuthScript::default()
        };
        let site = OAuthMcpServer::start(script).await.unwrap();
        let session = start(server("demo", &site.url, None), tmp.path()).await;
        assert_eq!(state(&session), McpServerState::Running, "{challenge:?}");
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
        let notes = session.status()[0].notes.join("\n");
        for list in ["ресурсов", "шаблонов адресов", "запросов"] {
            let why = "сервер отдаёт его только после входа: /mcp login demo";
            let note = format!("не удалось получить список {list}: {why}");
            assert!(notes.contains(&note), "{notes}");
        }
        // The user does so: everything is there.
        sign_in(&session).await.unwrap();
        let status = &session.status()[0];
        assert_eq!((status.resource_count, status.prompt_count), (7, 6));
        assert!(status.notes.iter().all(|note| !note.contains("вход")));
    }
}

#[tokio::test]
async fn a_server_with_public_tools_picks_up_a_sign_in_once() {
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        protected: LISTS,
        tools: McpScript {
            offers: Some(0),
            ..McpScript::default()
        },
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let config = server("demo", &site.url, None);
    let session = start(config.clone(), tmp.path()).await;
    assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    assert_eq!(session.status()[0].resource_count, 0);
    assert_eq!(session.status()[0].prompt_count, 0);

    let terminal = prepare(config, tmp.path());
    sign_in(&terminal).await.unwrap().connected.unwrap();
    terminal.shutdown().await;
    session.pick_up_sign_ins().await;
    let status = &session.status()[0];
    assert_eq!(status.state, McpServerState::Running);
    assert_eq!((status.resource_count, status.prompt_count), (7, 6));
    assert!(status.notes.iter().all(|note| !note.contains("вход")));
    let lists = count(&site, "list resources");
    session.pick_up_sign_ins().await;
    assert_eq!(count(&site, "list resources"), lists);
    session.shutdown().await;

    // A new session can only connect anonymously while the metadata are missing.
    // Seeing the same unusable record again is no reason to reconnect.
    site.script(|script| script.metadata = Metadata::Missing);
    let public = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&public), McpServerState::Running);
    assert_eq!(public.status()[0].resource_count, 0);
    let before = count(&site, "mcp none");
    public.pick_up_sign_ins().await;
    assert_eq!(count(&site, "mcp none"), before);
    public.shutdown().await;
}

/// The same where a sign-in does not help: nobody is sent to one, and what is wrong is said.
#[tokio::test]
async fn a_refused_list_names_a_sign_in_only_if_there_is_one() {
    for (key, why) in [
        (None, "Задайте верный ключ в headers"),
        (Some("Bearer wrong-key"), "сервер отклонил ключ"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let script = OAuthScript {
            metadata: Metadata::Missing,
            challenge: Challenge::Missing,
            protected: LISTS,
            tools: McpScript {
                offers: Some(0),
                ..McpScript::default()
            },
            ..OAuthScript::default()
        };
        let site = OAuthMcpServer::start(script).await.unwrap();
        let mut config = server("demo", &site.url, None);
        if let (McpTransport::Http { headers, .. }, Some(key)) = (&mut config.transport, key) {
            headers.insert("Authorization".to_owned(), EnvTemplate::new(key));
        }
        let session = start(config, tmp.path()).await;
        assert_eq!(state(&session), McpServerState::Running, "{key:?}");
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
        let notes = session.status()[0].notes.clone();
        for list in ["ресурсов", "шаблонов адресов", "запросов"] {
            let begin = format!("не удалось получить список {list}: ");
            let mut of_list = notes.iter().filter(|note| note.starts_with(&begin));
            assert!(of_list.any(|note| note.contains(why)), "{notes:?}");
        }
        assert!(!notes.concat().contains("/mcp login"), "{notes:?}");
    }
}

/// The tools of a server that has just been connected work while its long lists are read.
#[tokio::test]
async fn a_call_does_not_wait_for_the_lists() {
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        tools: McpScript {
            offers: Some(40),
            page_size: Some(2),
            page_delay: Duration::from_secs(1),
            ..McpScript::default()
        },
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let session = start(server("demo", &site.url, None), tmp.path()).await;
    let calls = async {
        while state(&session) != McpServerState::Running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let connected = std::time::Instant::now();
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
        let read = session.offers().attach("@demo:memo://readme", 1000).await;
        assert!(read.text.contains("The readme"), "{read:?}");
        assert!(session.status()[0].reading.resources);
        // The one who connects it waits for ten seconds.
        let waited = connected.elapsed();
        assert!(waited < Duration::from_secs(5), "{waited:?}");
    };
    let (signed_in, ()) = tokio::join!(sign_in(&session), calls);
    assert_eq!(signed_in.unwrap().connected, Ok(11));
}

/// What the same request would get again is no passing failure: only a sign-in helps. The old one stays
/// until then.
#[tokio::test]
async fn a_refresh_refused_for_good_asks_for_a_sign_in() {
    for error in [
        "invalid_grant",
        "invalid_client",
        "unauthorized_client",
        "invalid_request",
        "invalid_scope",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let site = site().await;
        let manager = start(server("demo", &site.url, None), tmp.path()).await;
        sign_in(&manager).await.unwrap();
        site.expire_access();
        site.script(|script| script.refresh = Refresh::Fails(400, error));
        let out = echo(&manager).await;
        assert!(out.text.contains("/mcp login demo"), "{}", out.text);
        assert_eq!(state(&manager), needs_sign_in(), "{error}");
        assert_eq!(stored(tmp.path()).len(), 1);
        assert_eq!(count(&site, "token refresh_token"), 1, "{error}");
        sign_in(&manager).await.unwrap();
        assert_eq!(echo(&manager).await.status, ToolOutcome::Ok, "{error}");
    }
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
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let pages = Arc::new(Mutex::new(Vec::new()));
    let signed_in = sign_in_with(&manager, |address| {
        let seen = Arc::clone(&pages);
        async move {
            let good = answer_of_the_user(&address).await.unwrap();
            let (base, _) = good.split_once('?').unwrap();
            for foreign in ["?code=evil&state=foreign", "?code=evil", ""] {
                let page = get(&format!("{base}{foreign}")).await.unwrap();
                seen.lock().unwrap().push(page);
            }
            get(&good).await.unwrap();
        }
    });
    assert!(signed_in.await.is_ok());
    let pages = pages.lock().unwrap();
    assert_eq!(pages.len(), 3);
    assert!(pages.iter().all(|page| page.starts_with("HTTP/1.1 400")));
    assert_eq!(count(&site, "token authorization_code"), 1);
}

/// A redirect to another origin is not followed at all. That the token does not go there `reqwest` sees
/// to itself; the call and the keys in the other headers of the settings stay by our own policy.
#[tokio::test]
async fn a_redirect_to_another_origin_gets_no_request() {
    let tmp = tempfile::tempdir().unwrap();
    let (site, other) = (site().await, site().await);
    let mut config = server("demo", &site.url, None);
    if let McpTransport::Http { headers, .. } = &mut config.transport {
        headers.insert("X-Api-Key".to_owned(), EnvTemplate::new("fake-key"));
    }
    let manager = start(config.clone(), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let elsewhere = other.url.clone();
    site.script(|script| script.answers = Answers::MovedTo(elsewhere));
    let out = echo(&manager).await;
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    let next = start(config, tmp.path()).await;
    assert!(matches!(state(&next), McpServerState::Failed(_)));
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
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let before = stored(tmp.path());
    site.script(|script| script.metadata = Metadata::Missing);
    let error = error_of(sign_in(&manager).await);
    assert!(error.contains("не поддерживает вход"), "{error}");
    let next = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&next), needs_sign_in());
    assert_eq!(stored(tmp.path()), before);

    site.script(|script| script.metadata = Metadata::Published);
    let healed = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(state(&healed), McpServerState::Running);
    // The server has not refused the stored sign-in: the session that could not use it tries it again.
    next.pick_up_sign_ins().await;
    assert_eq!(state(&next), McpServerState::Running);
}

/// "Needs sign-in" is said only where a sign-in can help; else the server has failed, and why is said.
#[tokio::test]
async fn a_401_needs_a_sign_in_only_if_there_is_one() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let started = async |url: &str| state(&start(server("demo", url, None), tmp.path()).await);
    let failed = |state: McpServerState| match state {
        McpServerState::Failed(why) => why,
        state => panic!("{state:?}"),
    };
    // The metadata say it when the answer does not.
    for challenge in [Challenge::Missing, Challenge::Plain] {
        site.script(|script| script.challenge = challenge);
        assert_eq!(started(&site.url).await, needs_sign_in(), "{challenge:?}");
    }
    let with_password = site.url.replace("http://", "http://user:fake-password@");
    let why = failed(started(&with_password).await);
    assert!(why.contains("имя и пароль"), "{why}");
    assert!(!why.contains("Подключиться снова"), "{why}");

    for challenge in [Challenge::Missing, Challenge::Plain] {
        site.script(|script| {
            script.metadata = Metadata::Missing;
            script.challenge = challenge;
        });
        let why = failed(started(&site.url).await);
        assert!(why.contains("headers"), "{challenge:?}: {why}");
        assert!(!why.contains("Подключиться снова"), "{why}");
    }
    // A failure on the way to the metadata is not taken for their absence.
    site.script(|script| script.metadata = Metadata::Failing);
    let why = failed(started(&site.url).await);
    assert!(why.contains("не удалось") && why.contains("503"), "{why}");
    assert!(!why.contains("headers"), "{why}");
    assert!(why.ends_with("Подключиться снова: /mcp"), "{why}");
    // Another error that quotes the words.
    let quoted = Answers::Broken(400, "the proxy says HTTP 401".to_owned());
    site.script(|script| {
        script.metadata = Metadata::Published;
        script.answers = quoted;
    });
    let why = failed(started(&site.url).await);
    assert!(why.contains("the proxy says"), "{why}");
}

#[tokio::test]
async fn servers_with_one_name_do_not_share_a_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let (own, foreign) = (site().await, site().await);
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
        registration: Registration::None,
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
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    assert_eq!(manager.sign_out("demo").await, Ok(SignedOut::NothingToDo));
    sign_in(&manager).await.unwrap();
    let begun = echo_tool(&manager);
    assert_eq!(manager.sign_out("demo").await, Ok(SignedOut::Removed));
    assert!(stored(tmp.path()).is_empty());
    assert_eq!(state(&manager), needs_sign_in());
    let calls = count(&site, "call echo");
    let out = call(&begun).await;
    assert!(out.text.contains("/mcp login demo"), "{}", out.text);
    assert_eq!(count(&site, "call echo"), calls);
    // The tool of the running session works again after the next sign-in.
    sign_in(&manager).await.unwrap();
    assert_eq!(call(&begun).await.status, ToolOutcome::Ok);

    // A sign-in can be removed from a server that may not start, too.
    let mut off = server("demo", &site.url, None);
    off.enabled = false;
    let end = prepare(off, tmp.path()).sign_out("demo").await;
    assert_eq!(end, Ok(SignedOut::Removed));
    assert!(stored(tmp.path()).is_empty());
}

/// `naparnik mcp logout` in a terminal, while a session is connected.
async fn log_out_in_a_terminal(site: &OAuthMcpServer, dir: &Path) {
    let terminal = prepare(server("demo", &site.url, None), dir);
    assert_eq!(terminal.sign_out("demo").await, Ok(SignedOut::Removed));
}

/// The way of a logout from the terminal into a running session: with a call, with a reading, with `/mcp`
/// or with `/mcp logout`. The server is not asked, so it does not matter what it says without a sign-in.
#[tokio::test]
async fn a_logout_made_elsewhere_disconnects_the_session() {
    for by in ["call", "reading", "/mcp", "/mcp logout"] {
        let tmp = tempfile::tempdir().unwrap();
        let (site, session) = with_offers(tmp.path()).await;
        let begun = echo_tool(&session);
        log_out_in_a_terminal(&site, tmp.path()).await;
        site.script(|script| {
            script.metadata = Metadata::Failing;
            script.challenge = Challenge::Missing;
        });
        match by {
            "call" => {
                let out = call(&begun).await;
                assert_eq!(out.status, ToolOutcome::Error);
                assert!(out.text.contains("the call was not made"), "{}", out.text);
                assert!(out.text.contains("/mcp login demo"), "{}", out.text);
            }
            "reading" => {
                let offers = session.offers();
                let read = offers.attach("@demo:memo://readme", 1000).await;
                assert!(read.text.contains("/mcp login demo"), "{read:?}");
            }
            "/mcp" => session.pick_up_sign_ins().await,
            _ => {
                let end = session.sign_out("demo").await;
                assert_eq!(end, Ok(SignedOut::Disconnected));
            }
        }
        assert_eq!(state(&session), needs_sign_in(), "{by}");
        assert!(session.tools().is_empty(), "{by}");
        assert_eq!(count(&site, "call echo"), 0);
        let again = session.sign_out("demo").await;
        assert_eq!(again, Ok(SignedOut::NothingToDo), "{by}");

        // The next sign-in in a terminal is picked up as ever.
        site.script(|script| script.metadata = Metadata::Published);
        let terminal = prepare(server("demo", &site.url, None), tmp.path());
        sign_in(&terminal).await.unwrap();
        assert_eq!(call(&begun).await.status, ToolOutcome::Ok, "{by}");
        assert_eq!(state(&session), McpServerState::Running, "{by}");
    }
}

/// A logout and a new sign-in in a terminal, before the session looks: it is signed in.
#[tokio::test]
async fn a_sign_in_replaced_elsewhere_is_no_logout() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let session = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&session).await.unwrap();
    log_out_in_a_terminal(&site, tmp.path()).await;
    sign_in(&prepare(server("demo", &site.url, None), tmp.path()))
        .await
        .unwrap();
    session.pick_up_sign_ins().await;
    assert_eq!(state(&session), McpServerState::Running);
    assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    // The token is of a new client: the session connects anew.
    site.expire_access();
    assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    assert_eq!(state(&session), McpServerState::Running);
}

/// A logout in a terminal while the session refreshes its token: it waits for the new token to be stored
/// and removes that.
#[tokio::test]
async fn a_logout_during_a_refresh_is_not_undone() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let session = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&session).await.unwrap();
    site.expire_access();
    site.script(|script| script.tokens_wait = true);
    let logout = async {
        while count(&site, "token refresh_token") == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut logout = std::pin::pin!(log_out_in_a_terminal(&site, tmp.path()));
        let early = Duration::from_millis(200);
        assert!(tokio::time::timeout(early, &mut logout).await.is_err());
        site.script(|script| script.tokens_wait = false);
        logout.await;
    };
    // How the call ends depends on which of the two is faster.
    let _ = tokio::join!(echo(&session), logout);
    assert!(stored(tmp.path()).is_empty());
    session.pick_up_sign_ins().await;
    assert_eq!(state(&session), needs_sign_in());
    assert!(stored(tmp.path()).is_empty());
}

/// A server with resources and prompts, and a session that is signed in to it.
async fn with_offers(dir: &Path) -> (OAuthMcpServer, McpManager) {
    let script = OAuthScript {
        tools: McpScript {
            offers: Some(0),
            ..McpScript::default()
        },
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let manager = start(server("demo", &site.url, None), dir).await;
    sign_in(&manager).await.unwrap();
    (site, manager)
}

/// While a server waits for a sign-in, whoever ended the one before, nothing of it is offered: neither
/// to the model nor in `/mcp`. The next sign-in brings all of it back.
#[tokio::test]
async fn a_server_that_waits_for_a_sign_in_offers_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (site, manager) = with_offers(tmp.path()).await;
    let mut registry = ToolRegistry::new();
    registry.share(manager.shared_tools());
    let offers = manager.offers();
    let counts = || {
        let status = &manager.status()[0];
        let (tools, chars) = (status.tool_count, status.definition_chars);
        (tools, chars > 0, status.resource_count, status.prompt_count)
    };
    let whole = (registry.names(), counts());
    assert!(whole.0.contains(&"mcp__demo__echo".to_owned()));
    assert!(whole.0.contains(&MCP_RESOURCE_TOOL.to_owned()));
    assert!(whole.1.0 > 0 && whole.1.2 > 0 && whole.1.3 > 0);
    for by_the_user in [true, false] {
        if by_the_user {
            assert_eq!(manager.sign_out("demo").await, Ok(SignedOut::Removed));
        } else {
            site.revoke();
            assert_eq!(echo(&manager).await.status, ToolOutcome::Error);
        }
        assert_eq!(state(&manager), needs_sign_in(), "{by_the_user}");
        assert_eq!(registry.names(), Vec::<String>::new(), "{by_the_user}");
        assert!(registry.client_tools().is_empty());
        assert_eq!(counts(), (0, false, 0, 0), "{by_the_user}");
        assert_eq!(manager.total_definition_chars(), 0);
        assert!(manager.resources().is_empty());
        assert!(offers.prompts().is_empty() && offers.resources().is_empty());
        // The user who names a resource all the same is told what to do.
        let attached = offers.attach("@demo:memo://readme", 1000).await;
        assert!(attached.text.contains("/mcp login demo"), "{attached:?}");

        sign_in(&manager).await.unwrap();
        assert_eq!((registry.names(), counts()), whole, "{by_the_user}");
        assert!(!offers.prompts().is_empty() && !offers.resources().is_empty());
    }
}

/// The connection is closed under a call and a reading: both end at once and say why.
#[tokio::test]
async fn a_logout_ends_the_calls_under_way() {
    let tmp = tempfile::tempdir().unwrap();
    let (site, manager) = with_offers(tmp.path()).await;
    let tool = |name: &str| {
        let mut tools = manager.tools().into_iter();
        tools.find(|tool| tool.spec().name == name).unwrap()
    };
    let (slow, reader) = (tool("mcp__demo__slow"), tool(MCP_RESOURCE_TOOL));
    let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
    let reading = json!({"server": "demo", "address": SLOW_RESOURCE});
    let logout = async {
        for line in ["call slow", &format!("read {SLOW_RESOURCE}")] {
            while count(&site, line) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert_eq!(manager.sign_out("demo").await, Ok(SignedOut::Removed));
    };
    let all = async {
        tokio::join!(
            slow.run(json!({"seconds": 300}), &ctx),
            reader.run(reading, &ctx),
            logout
        )
    };
    // Below the 60 seconds a call may take.
    let ended = tokio::time::timeout(Duration::from_secs(30), all).await;
    let (called, read, ()) = ended.unwrap();
    for out in [called, read] {
        assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
        assert!(out.text.contains("while the call was running"), "{out:?}");
        assert!(out.display.unwrap().contains("отключён во время вызова"));
    }
}

/// The last word of the user counts: a logout ends the sign-in that waits for the browser. A second
/// sign-in meanwhile does not begin.
#[tokio::test]
async fn a_logout_ends_a_sign_in_under_way() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let manager = Arc::new(start(server("demo", &site.url, None), tmp.path()).await);
    let (tell, address) = tokio::sync::oneshot::channel();
    let pending = Arc::clone(&manager);
    let login = tokio::spawn(async move {
        let mut tell = Some(tell);
        let opened = |address: &str| {
            let _ = tell.take().unwrap().send(address.to_owned());
        };
        let end = pending.sign_in("demo", opened, std::future::pending());
        end.await
    });
    let address = address.await.unwrap();
    let second = error_of(sign_in(&manager).await);
    assert!(second.contains("уже идёт"), "{second}");
    assert_eq!(manager.sign_out("demo").await, Ok(SignedOut::NothingToDo));
    assert!(error_of(login.await.unwrap()).contains("logout"));
    let back = answer_of_the_user(&address).await.unwrap();
    assert!(get(&back).await.is_err());
    assert!(stored(tmp.path()).is_empty());
    sign_in(&manager).await.unwrap();
}

#[tokio::test]
async fn a_sign_in_that_is_given_up_stores_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let given_up = async || {
        let (tell, address) = tokio::sync::oneshot::channel();
        let mut tell = Some(tell);
        let opened = |address: &str| drop(tell.take().unwrap().send(address.to_owned()));
        let (mark, marked) = tokio::sync::oneshot::channel();
        let cancel = async { drop(mark.send(address.await.unwrap())) };
        let end = manager.sign_in("demo", opened, cancel).await;
        assert_eq!(end.unwrap_err(), SignInError::Cancelled);
        // The listener is gone with it.
        let back = answer_of_the_user(&marked.await.unwrap()).await.unwrap();
        assert!(get(&back).await.is_err());
    };
    given_up().await;
    assert!(stored(tmp.path()).is_empty());
    assert_eq!(count(&site, "token authorization_code"), 0);

    // The connection there is stays. The server may have refused the client in the browser, so the next
    // sign-in is with a new one.
    sign_in(&manager).await.unwrap();
    let registered = count(&site, "register");
    given_up().await;
    assert_eq!(count(&site, "register"), registered);
    assert_eq!(state(&manager), McpServerState::Running);
    site.expire_access();
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    sign_in(&manager).await.unwrap();
    assert_eq!(count(&site, "register"), registered + 1);
}

/// Given up while the server is connected again: the sign-in is stored, the state is true, and the next
/// call or `/mcp` connects.
#[tokio::test]
async fn a_reconnection_that_is_given_up_leaves_a_true_state() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let answers = |answers: Answers| site.script(|script| script.answers = answers);
    // From the way through the browser on the server is silent.
    let browser = |address: &str| {
        answers(Answers::Stalled);
        let address = address.to_owned();
        drop(tokio::spawn(async move { browse(&address).await }));
    };
    let exchanged = async |times: usize, then: Duration| {
        while count(&site, "token authorization_code") < times {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(then).await;
    };

    // While the old connection is closed; the caller hears of it.
    let cancel = exchanged(2, Duration::from_millis(100));
    let end = manager.sign_in("demo", browser, cancel).await.unwrap();
    assert!(end.connected.unwrap_err().contains("прервано"));
    assert_eq!(state(&manager), McpServerState::Disconnected);
    answers(Answers::Normally);
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    assert_eq!(state(&manager), McpServerState::Running);

    // While the new one starts; the future is dropped.
    tokio::select! {
        end = manager.sign_in("demo", browser, std::future::pending()) => panic!("{end:?}"),
        () = exchanged(3, Duration::from_secs(3)) => {}
    }
    assert_eq!(state(&manager), McpServerState::Disconnected);
    answers(Answers::Normally);
    manager.pick_up_sign_ins().await;
    assert_eq!(state(&manager), McpServerState::Running);
}

/// The user is signed in, the server does not start: that is said, no tools are promised, and the next
/// call tries again.
#[tokio::test]
async fn a_server_that_does_not_start_after_the_sign_in_is_said_so() {
    let tmp = tempfile::tempdir().unwrap();
    let site = site().await;
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    sign_in(&manager).await.unwrap();
    let broken = McpScript {
        list_error: Some("no tools today".to_owned()),
        ..McpScript::default()
    };
    site.script(|script| script.tools = broken);
    let why = sign_in(&manager).await.unwrap().connected.unwrap_err();
    assert!(why.contains("no tools today"), "{why}");
    assert!(matches!(state(&manager), McpServerState::Failed(_)));
    site.script(|script| script.tools = McpScript::default());
    assert_eq!(echo(&manager).await.status, ToolOutcome::Ok);
    assert_eq!(state(&manager), McpServerState::Running);
}

/// A server that quotes what it was sent does not get it onto the screen.
#[tokio::test]
async fn the_error_of_a_sign_in_quotes_no_secret() {
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        registration: Registration::WithSecret,
        quoting: true,
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let manager = start(server("demo", &site.url, None), tmp.path()).await;
    let error = error_of(sign_in(&manager).await);
    assert!(error.contains("***"), "{error}");
    let secrets = site.secrets();
    assert!(secrets.len() >= 3, "{secrets:?}");
    for secret in secrets {
        assert!(!error.contains(&secret), "{secret}: {error}");
    }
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

    let site = site().await;
    let mut keyed = server("demo", &site.url, None);
    if let McpTransport::Http { headers, .. } = &mut keyed.transport {
        let key = EnvTemplate::new("Bearer wrong-key");
        headers.insert("authorization".to_owned(), key);
    }
    let keyed = start(keyed, tmp.path()).await;
    let shown = state(&keyed).describe();
    assert!(shown.contains("отклонил ключ"), "{shown}");
    assert!(!shown.contains("Подключиться снова"), "{shown}");
    assert!(error_of(sign_in(&keyed).await).contains("Authorization"));
    let unknown = keyed.sign_in("nobody", |_| (), std::future::pending());
    assert!(error_of(unknown.await).contains("нет сервера"));
}
