//! A server whose tools, prompts and resources change when the client connects again.

#[cfg(test)]
mod sign_in;

use std::path::Path;
use std::time::Duration;

use naparnik_core::tool::ToolOutcome;
use naparnik_core::workmate::Invocation;
use naparnik_mcp::{McpManager, McpServerState};
use naparnik_testkit::mcp::McpScript;
use naparnik_testkit::oauth::{Answers, OAuthMcpServer, OAuthScript};
use rmcp::model::{Prompt, PromptArgument, Resource};
use sign_in::{echo, prepare, server, sign_in, start};

const MENTION: &str = "@demo:memo://note/9!";

fn review(first: &str, second: &str) -> Prompt {
    let arguments = [first, second].map(|name| PromptArgument::new(name).with_required(true));
    Prompt::new("review", None::<String>, Some(Vec::from(arguments)))
}

fn command() -> Invocation {
    Invocation {
        name: "demo:review".to_owned(),
        args: "main x.rs".to_owned(),
    }
}

fn initial_lists() -> McpScript {
    McpScript {
        offers: Some(0),
        prompts: vec![review("file", "focus")],
        resources: vec![Resource::new("memo://note/9!", "Loud")],
        ..McpScript::default()
    }
}

/// Drop the runtime that owns the client transport. The server still answers on the test
/// runtime, but the manager sees a closed connection only on its next request.
#[cfg(test)]
async fn disconnected(site: &OAuthMcpServer, dir: &Path) -> McpManager {
    let config = server("demo", &site.url, None);
    let dir = dir.to_owned();
    let manager = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(start(config, &dir))
    })
    .await
    .unwrap();
    assert_eq!(manager.status()[0].state, McpServerState::Running);
    manager
}

#[tokio::test]
async fn a_failed_http_restart_is_retried_by_mcp_or_the_next_call() {
    for by_command in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let site = OAuthMcpServer::start(OAuthScript {
            protected: &["resources/read"],
            ..OAuthScript::default()
        })
        .await
        .unwrap();
        let session = disconnected(&site, tmp.path()).await;
        site.script(|s| s.answers = Answers::Broken(503, "busy".to_owned()));
        for _ in 0..=naparnik_mcp::MAX_RESTARTS {
            let failed = echo(&session).await;
            assert_eq!(failed.status, ToolOutcome::Error);
            assert!(failed.text.contains("The call was not sent"));
            let shown = failed.display.unwrap();
            assert!(shown.contains("demo") && shown.contains("/mcp"), "{shown}");
            assert!(shown.contains("при следующем вызове"), "{shown}");
            assert!(session.status()[0].state.describe().ends_with("/mcp"));
        }

        site.script(|s| s.answers = Answers::Normally);
        if by_command {
            session.pick_up_sign_ins().await;
            assert_eq!(session.status()[0].state, McpServerState::Running);
        }
        assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
        assert_eq!(session.status()[0].state, McpServerState::Running);
        let log = site.log.lines();
        assert_eq!(log.iter().filter(|s| *s == "call echo").count(), 1);
    }
}

#[tokio::test]
async fn a_closed_connection_is_detected_before_using_either_list() {
    let tmp = tempfile::tempdir().unwrap();
    let script = OAuthScript {
        protected: &["tools/call"],
        tools: initial_lists(),
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    // Each operation must be the first one to notice the lost connection.
    let prompts = disconnected(&site, tmp.path()).await;
    let resources = disconnected(&site, tmp.path()).await;
    assert_eq!(prompts.offers().prompts()[0].args, "<file> <focus>");
    assert_eq!(
        resources.offers().resources()[0].word,
        "demo:memo://note/9!"
    );
    site.script(|script| {
        script.tools.prompts.clear();
        script.tools.resources.clear();
    });
    let mut call = command();
    call.args = "x.rs".to_owned();
    let answer = prompts.offers().prompt(&call).await.unwrap();
    assert_eq!(answer.first_line, "Review x.rs, focus: -");
    resources.offers().attach(MENTION, 1000).await;
    assert_eq!(reads(&site), ["read memo://note/9"]);
}

async fn changed(dir: &Path) -> (OAuthMcpServer, McpManager) {
    changed_within(dir, Duration::from_secs(60)).await
}

/// The lists are public. A call picks up the sign-in made in another session and opens a new
/// connection. Its lists arrive late, with the arguments reversed and the marked address gone.
#[cfg(test)]
async fn changed_within(dir: &Path, timeout: Duration) -> (OAuthMcpServer, McpManager) {
    let script = OAuthScript {
        protected: &["tools/call", "prompts/get", "resources/read"],
        tools: initial_lists(),
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let mut config = server("demo", &site.url, None);
    config.tool_timeout = timeout;
    let session = start(config.clone(), dir).await;
    assert!(session.status()[0].notes.iter().all(|n| !n.contains("a/b")));
    let other = prepare(config, dir);
    sign_in(&other).await.unwrap();
    other.shutdown().await;
    site.script(|script| {
        script.tools.duplicates = true;
        script.tools.prompts = vec![review("focus", "file")];
        script.tools.resources.clear();
        script.tools.page_delay = Duration::from_secs(1);
    });
    (site, session)
}

#[tokio::test]
async fn a_late_list_leaves_the_prompt_visible_and_suggests_retrying() {
    let tmp = tempfile::tempdir().unwrap();
    let (site, session) = changed_within(tmp.path(), Duration::from_secs(2)).await;
    site.script(|script| script.tools.page_delay = Duration::from_secs(10));
    assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    let offers = session.offers();
    let why = offers.prompt(&command()).await.unwrap_err();
    assert_eq!(offers.prompts()[0].name, "demo:review");
    assert_eq!(
        why,
        "список запросов ещё читается. За 2 с сервер MCP demo не передал его целиком. Повторите команду позже"
    );
    assert!(!site.log.lines().iter().any(|line| line == "prompt review"));
}

fn reads(site: &OAuthMcpServer) -> Vec<String> {
    let mut lines = site.log.lines();
    lines.retain(|line| line.starts_with("read "));
    lines
}

#[tokio::test]
async fn the_old_lists_stay_visible_but_only_the_new_ones_guide_calls() {
    let tmp = tempfile::tempdir().unwrap();
    let (site, session) = changed(tmp.path()).await;
    let offers = session.offers();
    let before = session.status()[0].resource_count;
    assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    let status = &session.status()[0];
    assert!(status.reading.prompts && status.reading.resources);
    assert_eq!(status.resource_count, before);
    assert_eq!(offers.prompts()[0].args, "<file> <focus>");
    assert_eq!(offers.resources()[0].word, "demo:memo://note/9!");
    let call = command();
    let (answer, _) = tokio::join!(offers.prompt(&call), offers.attach(MENTION, 1000));
    assert_eq!(answer.unwrap().first_line, "Review x.rs, focus: main");
    session.lists_read().await;
    assert_eq!(offers.prompts()[0].args, "<focus> <file>");
    assert_eq!(session.status()[0].resource_count, before - 1);
    offers.attach(MENTION, 1000).await;
    assert_eq!(reads(&site), ["read memo://note/9", "read memo://note/9"]);
}

#[tokio::test]
async fn status_replaces_tool_warnings_on_every_connection() {
    let tmp = tempfile::tempdir().unwrap();
    let (site, session) = changed(tmp.path()).await;
    assert_eq!(echo(&session).await.status, ToolOutcome::Ok);
    let notes = session.status()[0].notes.join("\n");
    assert!(notes.contains("a/b") && notes.contains("a_b"), "{notes}");
    site.script(|script| script.tools = McpScript::default());
    sign_in(&session).await.unwrap().connected.unwrap();
    assert!(session.status()[0].notes.is_empty());
}

#[tokio::test]
async fn a_prompt_that_reconnects_uses_the_new_argument_order() {
    let tmp = tempfile::tempdir().unwrap();
    let (_site, session) = changed(tmp.path()).await;
    let answer = session.offers().prompt(&command()).await.unwrap();
    assert_eq!(answer.first_line, "Review x.rs, focus: main");
}

#[tokio::test]
async fn a_read_that_reconnects_checks_the_address_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (site, session) = changed(tmp.path()).await;
    let attached = session.offers().attach(MENTION, 1000).await;
    assert_eq!(reads(&site), ["read memo://note/9"]);
    assert!(attached.text.contains("address=\"memo://note/9\""));
}
