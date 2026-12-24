//! What MCP servers offer besides tools, as the engine uses it: the resources a message names go
//! behind it, and one tool for all servers is decided as a tool of the server it reads.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::{Harness, budget, config, policy_with};
use naparnik_api::{OutgoingContent, Role};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::protocol::{CallStatus, Event, Risk};
use naparnik_core::queue::Queued;
use naparnik_core::server_offers::{
    Attached, PromptCommand, PromptText, ResourceHint, ServerOffers,
};
use naparnik_core::slash::{Command, parse_with};
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_core::workmate::{Catalog, Invocation, help_lines};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::{Value, json};

/// Keeps the texts it was asked about and attaches `[resource N]` to those with an `@`.
#[derive(Debug, Clone, Default)]
struct Offers(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl ServerOffers for Offers {
    fn prompts(&self) -> Vec<PromptCommand> {
        vec![PromptCommand {
            name: "srv:ask".to_owned(),
            args: "<what>".to_owned(),
            about: "Asks".to_owned(),
        }]
    }

    fn resources(&self) -> Vec<ResourceHint> {
        Vec::new()
    }

    async fn prompt(&self, _: &Invocation) -> Result<PromptText, String> {
        Err(String::new())
    }

    async fn attach(&self, text: &str, _: usize) -> Attached {
        let mut asked = self.0.lock().unwrap();
        asked.push(text.to_owned());
        if !text.contains('@') {
            return Attached::default();
        }
        let message = format!("resource {}", asked.len());
        Attached {
            text: format!("\n[{message}]"),
            events: vec![Event::Notice { message }],
        }
    }
}

/// Reads the server its argument names.
struct Reader;

#[async_trait]
impl Tool for Reader {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "reader".to_owned(),
            description: String::new(),
            parameters: json!({"type": "object"}),
        }
    }

    fn decided_as(&self, args: &Value) -> Option<String> {
        Some(format!("mcp__{}__read_resource", args["server"].as_str()?))
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, _: &Value, _: &ToolContext) -> String {
        "address".to_owned()
    }

    async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
        ToolOutput::ok("text")
    }
}

/// Plan mode, where a tool of a server needs one of the rules `allow`.
async fn start(script: ScriptedBackend, offers: &Offers, allow: &[&str]) -> Harness {
    script.always_budget(Ok(budget()));
    let mut config = config();
    config.offers = Some(Arc::new(offers.clone()));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(Reader)).unwrap();
    let rules = PermissionRules {
        allow: allow.iter().map(|rule| (*rule).to_owned()).collect(),
        ..PermissionRules::default()
    };
    let policy = policy_with(PermissionMode::Plan, rules);
    Harness::start(script, tools, policy, config).await
}

fn sent(h: &Harness) -> Vec<String> {
    let text = |content| match content {
        OutgoingContent::Text(text) => Some(text),
        OutgoingContent::ToolResults(_) => None,
    };
    let messages = h.sent().into_iter().filter(|m| m.role == Role::User);
    messages.filter_map(|m| text(m.content)).collect()
}

fn call(server: &str) -> SseBuilder {
    let args = format!("{{\"server\":\"{server}\"}}");
    let calls = [("c1", "reader", args.as_str())];
    SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final("a1", "u1", "", &calls, "tool_calls", None)
}

/// The message on the screen and in the journal is the typed one.
#[tokio::test]
async fn resources_go_behind_the_message_that_names_them() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(SseBuilder::answer("u1", "a1", "Ок."))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let offers = Offers::default();
    let mut h = start(script, &offers, &[]).await;
    h.input("see @srv:a");
    let events = h.turn().await;
    let text = "see @srv:a".to_owned();
    assert!(events.contains(&Event::UserMessage { text }), "{events:?}");
    let message = "resource 1".to_owned();
    assert!(events.contains(&Event::Notice { message }), "{events:?}");
    // The text of a server for its prompt names nothing.
    let call = Invocation {
        name: "srv:ask".to_owned(),
        args: String::new(),
    };
    h.input(&call.message("see @srv:b"));
    h.turn().await;
    let sent = sent(&h);
    assert!(sent[0].ends_with("\n[resource 1]"), "{sent:?}");
    assert!(!sent[1].contains("[resource"), "{sent:?}");
    assert_eq!(*offers.0.lock().unwrap(), ["see @srv:a", "/srv:ask"]);
    h.finish().await;
}

/// A message typed during a turn gets its resources too.
#[tokio::test]
async fn a_message_within_a_turn_gets_its_resources() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call("its"))
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "reader", "ok", None))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let offers = Offers::default();
    let mut h = start(script, &offers, &["mcp__its__*"]).await;
    let typed = Queued::Message("and @srv:b".to_owned());
    h.engine.queue.push(typed);
    h.input("one");
    h.turn().await;
    let sent = sent(&h);
    assert!(sent[1].ends_with("\n[resource 2]"), "{sent:?}");
    h.finish().await;
}

/// In plan mode a tool of a server runs only with an `allow` rule: a rule for the tools of the
/// server is one for its resources, and no other is.
#[tokio::test]
async fn a_reading_is_decided_as_a_tool_of_its_server() {
    for (server, expected) in [("its", CallStatus::Ok), ("other", CallStatus::Rejected)] {
        let script = ScriptedBackend::new();
        let status = if server == "its" { "ok" } else { "rejected" };
        let done = SseBuilder::new()
            .tool_message("t1", "a1", "c1", "reader", status, None)
            .assistant_start("a2", "t1")
            .assistant_final("a2", "t1", "Ок.", &[], "stop", None);
        script
            .expect_create("conv-1")
            .expect_send(call(server))
            .expect_send(done);
        let mut h = start(script, &Offers::default(), &["mcp__its__*"]).await;
        h.input("read");
        let events = h.turn().await;
        let status = events.iter().find_map(|event| match event {
            Event::ToolCallFinished { status, .. } => Some(*status),
            _ => None,
        });
        assert_eq!(status, Some(expected), "{server}");
        h.finish().await;
    }
}

#[test]
fn a_prompt_is_a_command_unless_a_command_of_the_user_has_its_name() {
    let offers = || Arc::new(Offers::default());
    let catalog = Catalog::default().with_offers(offers());
    let parsed = parse_with("/SRV:ask  the way ", &catalog);
    let expected = Invocation {
        name: "SRV:ask".to_owned(),
        args: "the way".to_owned(),
    };
    assert_eq!(parsed, Some(Command::Workmate(expected)));
    for unknown in ["/srv:other", "/ask", "/srv"] {
        let parsed = parse_with(unknown, &catalog);
        assert_eq!(parsed, Some(Command::Unknown(unknown.to_owned())));
    }
    assert!(catalog.hidden_prompts().is_empty());
    let help = help_lines(&catalog).join("\n");
    assert!(help.contains("/srv:ask <what>"), "{help}");
}

/// Windows has no file names with a colon.
#[cfg(unix)]
#[test]
fn a_command_of_the_user_hides_a_prompt_with_its_name() {
    use naparnik_core::workmate::{LoadOptions, Locations};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(".workmate/commands");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("srv:ask.md"), "mine").unwrap();
    let locations = Locations {
        project: tmp.path().to_owned(),
        ..Locations::default()
    };
    let options = LoadOptions {
        enabled: true,
        project_trusted: true,
        ..LoadOptions::default()
    };
    let catalog = Catalog::load(&locations, options).with_offers(Arc::new(Offers::default()));
    assert_eq!(catalog.hidden_prompts(), ["srv:ask"]);
    assert!(!catalog.has_prompt("srv:ask") && catalog.prompts().is_empty());
    let call = Invocation {
        name: "srv:ask".to_owned(),
        args: String::new(),
    };
    assert_eq!(catalog.expand(&call).unwrap().text(), "mine");
}
