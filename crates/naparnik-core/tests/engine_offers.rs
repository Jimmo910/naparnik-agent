//! What MCP servers offer besides tools, as the engine uses it: the resources a message names go
//! behind it, and one tool for all servers is decided as a tool of the server it reads.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::{Harness, budget, config, policy_with};
use naparnik_api::{OutgoingContent, Role};
use naparnik_core::config::{HookEvent, PermissionMode, PermissionRules};
use naparnik_core::engine::EngineConfig;
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::protocol::{CallStatus, Decision, Event, Op, Risk};
use naparnik_core::queue::Queued;
use naparnik_core::sandbox::Refusal;
use naparnik_core::server_offers::{
    Attached, PromptCommand, PromptText, ResourceHint, ServerOffers,
};
use naparnik_core::slash::{Command, parse_with};
use naparnik_core::tool::{
    Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec, known_names, server_call_name,
};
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
        Some(server_call_name(args["server"].as_str()?, "reader"))
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        Risk::ReadOnly
    }

    fn summary(&self, args: &Value, _: &ToolContext) -> String {
        format!("{}:address", args["server"].as_str().unwrap_or_default())
    }

    async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
        ToolOutput::ok("text")
    }
}

/// Hooks for the calls one of whose known names begins with `prefix` (`mcp__its__` stands for the
/// pattern `mcp__its__*`). Keeps the names it was given.
#[derive(Debug, Clone, Default)]
struct Guard {
    prefix: &'static str,
    refuses: bool,
    got: Arc<Mutex<Vec<(HookEvent, Value)>>>,
}

#[async_trait]
impl HookRunner for Guard {
    fn wants(&self, event: HookEvent, tool: Option<&str>) -> bool {
        event.is_about_tool()
            && tool.is_some_and(|tool| known_names(tool).any(|n| n.starts_with(self.prefix)))
    }

    async fn run(&self, call: HookCall, _: &ToolContext) -> HookAnswer {
        let seen = (call.event, call.data["tool"].clone());
        self.got.lock().unwrap().push(seen);
        let refusal = Refusal {
            model: "no".to_owned(),
            screen: "no".to_owned(),
        };
        HookAnswer {
            refusal: self.refuses.then_some(refusal),
            texts: Vec::new(),
        }
    }
}

async fn start_with(
    script: ScriptedBackend,
    policy: PermissionPolicy,
    change: impl FnOnce(&mut EngineConfig),
) -> Harness {
    script.always_budget(Ok(budget()));
    let mut config = config();
    change(&mut config);
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(Reader)).unwrap();
    Harness::start(script, tools, policy, config).await
}

fn rules(rules: &[&str]) -> Vec<String> {
    rules.iter().map(|rule| (*rule).to_owned()).collect()
}

/// Plan mode, where a tool of a server needs one of the rules `allow`.
async fn start(script: ScriptedBackend, offers: &Offers, allow: &[&str]) -> Harness {
    let allow = PermissionRules {
        allow: rules(allow),
        ..PermissionRules::default()
    };
    let policy = policy_with(PermissionMode::Plan, allow);
    let offers = Arc::new(offers.clone());
    start_with(script, policy, |config| config.offers = Some(offers)).await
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

/// The front end tells the typed words of a message with a paste: only they name resources, in this
/// message, in a question of `/btw` and in one that waited in the queue. The next message is its own.
#[tokio::test]
async fn the_pasted_text_of_a_message_names_no_resource() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call("its"))
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "reader", "ok", None))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."))
        .expect_send(SseBuilder::answer("u3", "a3", "Ок."))
        .expect_send(SseBuilder::answer("u4", "a4", "Ок."))
        .expect_send(SseBuilder::answer("u5", "a5", "Ок."));
    let offers = Offers::default();
    let mut h = start(script, &offers, &["mcp__its__*"]).await;
    let waiting = Queued::Message("and @srv:pasted".to_owned());
    h.engine.queue.push_typed(waiting, Some("and ".to_owned()));
    h.input("one");
    h.turn().await;
    let typed = |words: &str| Op::Typed {
        words: words.to_owned(),
    };
    h.send(typed("see "));
    h.input("see @srv:pasted");
    let events = h.turn().await;
    let text = "see @srv:pasted".to_owned();
    assert!(events.contains(&Event::UserMessage { text }), "{events:?}");
    h.send(typed("why @srv:b\n"));
    h.send(Op::Btw {
        text: "why @srv:b @srv:pasted".to_owned(),
    });
    h.turn().await;
    h.input("@srv:c");
    h.turn().await;
    let asked = offers.0.lock().unwrap().clone();
    assert_eq!(asked, ["one", "and ", "see ", "why @srv:b\n", "@srv:c"]);
    let sent = sent(&h);
    assert!(sent[1].ends_with("and @srv:pasted"), "{sent:?}");
    assert!(sent[2].ends_with("see @srv:pasted"), "{sent:?}");
    h.finish().await;
}

/// A command that waited with it hides nothing of what the user typed after it.
#[tokio::test]
async fn a_message_behind_a_waiting_command_gets_its_resources() {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call("its"))
        .expect_send(SseBuilder::new().tool_message("t1", "a1", "c1", "reader", "ok", None))
        .expect_send(SseBuilder::answer("u2", "a2", "Ок."));
    let offers = Offers::default();
    let mut h = start(script, &offers, &["mcp__its__*"]).await;
    let command = Invocation {
        name: "agents".to_owned(),
        args: "run a x".to_owned(),
    };
    let command = command.message("Start one run_agent, not @srv:c");
    for text in [command, "see @srv:b".to_owned()] {
        h.engine.queue.push(Queued::Message(text));
    }
    h.input("one");
    h.turn().await;
    let asked = offers.0.lock().unwrap().clone();
    assert_eq!(asked, ["one", "/agents run a x\n\nsee @srv:b"]);
    assert!(sent(&h)[1].ends_with("\n[resource 2]"));
    h.finish().await;
}

/// The end of the model's reading from `server` under `policy`.
async fn read(
    server: &str,
    policy: PermissionPolicy,
    expected: CallStatus,
    change: impl FnOnce(&mut EngineConfig),
) -> Harness {
    let script = ScriptedBackend::new();
    let status = if expected == CallStatus::Ok {
        "ok"
    } else {
        "rejected"
    };
    let done = SseBuilder::new()
        .tool_message("t1", "a1", "c1", "reader", status, None)
        .assistant_start("a2", "t1")
        .assistant_final("a2", "t1", "Ок.", &[], "stop", None);
    script
        .expect_create("conv-1")
        .expect_send(call(server))
        .expect_send(done);
    let mut h = start_with(script, policy, change).await;
    h.input("read");
    let asks = |e: &Event| matches!(e, Event::ApprovalRequested { .. });
    let ends = |e: &Event| matches!(e, Event::TurnCompleted { .. });
    let mut events = h.until(|e| asks(e) || ends(e)).await;
    if events.last().is_some_and(asks) {
        h.send(Op::Approval {
            request_id: Harness::request_id(&events),
            decision: Decision::AllowAlways,
        });
        events.extend(h.turn().await);
    }
    let status = events.iter().find_map(|event| match event {
        Event::ToolCallFinished { status, .. } => Some(*status),
        _ => None,
    });
    assert_eq!(status, Some(expected), "{server}");
    h
}

/// In plan mode a tool of a server runs only with an `allow` rule: a rule for all tools of the
/// server is one for its resources, and one for some of them is not.
#[tokio::test]
async fn a_reading_in_plan_mode_needs_a_rule() {
    use CallStatus::{Ok, Rejected};
    for (server, rule, expected) in [
        ("its", "mcp__its__*", Ok),
        ("its", "reader", Ok),
        ("its", "reader(its:*)", Ok),
        ("other", "mcp__its__*", Rejected),
        ("other", "reader(its:*)", Rejected),
        ("its", "mcp__its__reader", Rejected),
        ("its", "mcp__its__read*", Rejected),
    ] {
        let allow = PermissionRules {
            allow: rules(&[rule]),
            ..PermissionRules::default()
        };
        let policy = policy_with(PermissionMode::Plan, allow);
        read(server, policy, expected, |_| {}).await.finish().await;
    }
}

/// `deny` holds a reading back under the name of its tool and for all tools of the server.
#[tokio::test]
async fn a_reading_is_denied_by_the_name_of_its_tool_and_for_the_server() {
    use CallStatus::{Ok, Rejected};
    for (rule, expected) in [
        ("reader", Rejected),
        ("mcp__its__*", Rejected),
        ("reader(*address)", Rejected),
        ("mcp__other__*", Ok),
    ] {
        let deny = PermissionRules {
            deny: rules(&[rule]),
            ..PermissionRules::default()
        };
        let policy = policy_with(PermissionMode::FullAuto, deny);
        read("its", policy, expected, |_| {}).await.finish().await;
    }
}

#[tokio::test]
async fn hooks_for_the_tools_of_a_server_run_for_its_resources() {
    let before = (HookEvent::BeforeTool, json!("reader"));
    let after = (HookEvent::AfterTool, json!("reader"));
    for (prefix, refuses, runs) in [
        ("mcp__its__", true, vec![before.clone()]),
        ("reader", false, vec![before, after]),
        ("mcp__other__", true, vec![]),
    ] {
        let guard = Guard {
            prefix,
            refuses,
            ..Guard::default()
        };
        let refused = refuses && !runs.is_empty();
        let expected = if refused {
            CallStatus::Rejected
        } else {
            CallStatus::Ok
        };
        let hooks: Arc<dyn HookRunner> = Arc::new(guard.clone());
        let policy = policy_with(PermissionMode::FullAuto, PermissionRules::default());
        let hook = |config: &mut EngineConfig| config.hooks = Some(hooks);
        read("its", policy, expected, hook).await.finish().await;
        assert_eq!(*guard.got.lock().unwrap(), runs, "{prefix}");
    }
}

/// The rule of "always" is for the resources of that server only.
#[tokio::test]
async fn always_saves_a_rule_for_the_resources_of_the_server() {
    let saved: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = Arc::clone(&saved);
    let persist = move |config: &mut EngineConfig| {
        config.persist_rule = Some(Arc::new(move |rule: &str| {
            kept.lock().unwrap().push(rule.to_owned());
            Ok(String::new())
        }));
    };
    let policy = policy_with(PermissionMode::Ask, PermissionRules::default());
    let h = read("its", policy, CallStatus::Ok, persist).await;
    assert_eq!(*saved.lock().unwrap(), ["reader(its:*)"]);
    h.finish().await;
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
