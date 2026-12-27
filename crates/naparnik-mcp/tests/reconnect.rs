//! A server whose tools, prompts and resources change when the client connects again.

#[cfg(test)]
mod sign_in;

use std::path::Path;
use std::time::Duration;

use naparnik_core::tool::ToolOutcome;
use naparnik_core::workmate::Invocation;
use naparnik_mcp::McpManager;
use naparnik_testkit::mcp::McpScript;
use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript};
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

/// The lists are public. A call picks up the sign-in made in another session and opens a new
/// connection. Its lists arrive late, with the arguments reversed and the marked address gone.
#[cfg(test)]
async fn changed(dir: &Path) -> (OAuthMcpServer, McpManager) {
    let script = OAuthScript {
        protected: &["tools/call", "prompts/get", "resources/read"],
        tools: McpScript {
            offers: Some(0),
            prompts: vec![review("file", "focus")],
            resources: vec![Resource::new("memo://note/9!", "Loud")],
            ..McpScript::default()
        },
        ..OAuthScript::default()
    };
    let site = OAuthMcpServer::start(script).await.unwrap();
    let config = server("demo", &site.url, None);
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
