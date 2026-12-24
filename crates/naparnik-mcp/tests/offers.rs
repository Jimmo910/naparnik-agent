//! Resources and prompts of a server: the lists with their limits, the tool of the model, the words
//! `@server:address` and the prompts.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::config::{FilePins, McpServerConfig, McpServerName, McpSource, McpTransport};
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::server_offers::PromptText;
use naparnik_core::tool::{MCP_RESOURCE_TOOL, Tool, ToolContext, ToolOutcome, ToolOutput};
use naparnik_core::workmate::Invocation;
use naparnik_mcp::{MAX_PROMPTS, MAX_RESOURCES, McpManager, McpStartOptions};
use naparnik_testkit::mcp::offers::{BIG_CHARS, README_TEXT};
use naparnik_testkit::mcp::{McpHttpServer, McpScript};
use serde_json::{Value, json};

/// The usable resources and the template of the server.
const RESOURCES: usize = 7;
const PROMPTS: usize = 4;

async fn site(offers: Option<usize>) -> McpHttpServer {
    let script = McpScript {
        offers,
        ..McpScript::default()
    };
    McpHttpServer::scripted(script).await.unwrap()
}

/// The server `demo` at the address of `site`.
async fn start(site: &McpHttpServer) -> McpManager {
    let name = McpServerName::try_from("demo".to_owned()).unwrap();
    let config = McpServerConfig {
        name: name.clone(),
        source: McpSource::User,
        transport: McpTransport::Http {
            url: site.url.clone(),
            headers: BTreeMap::new(),
            oauth_client_id: None,
        },
        enabled: true,
        startup_timeout: Duration::from_secs(30),
        tool_timeout: Duration::from_secs(30),
        tools_allow: None,
        tools_deny: Vec::new(),
    };
    let options = McpStartOptions {
        project_root: std::env::temp_dir(),
        project_trusted: false,
        trust_changed: false,
        env: Arc::new(HashMap::<String, String>::new()),
        trusted_files: FilePins::new(),
        sandbox: Arc::new(CommandSandbox::off()),
        hidden_env: Vec::new(),
    };
    McpManager::start(&[(name, config)].into_iter().collect(), options).await
}

fn ctx() -> ToolContext {
    ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
}

fn resource_tool(manager: &McpManager) -> Option<Arc<dyn Tool>> {
    let mut tools = manager.tools().into_iter();
    tools.find(|tool| tool.spec().name == MCP_RESOURCE_TOOL)
}

fn reads(site: &McpHttpServer) -> Vec<String> {
    let mut lines = site.log.lines();
    lines.retain(|line| line.starts_with("read "));
    lines
}

async fn read(tool: &Arc<dyn Tool>, address: &str) -> ToolOutput {
    let args = json!({"server": "demo", "address": address});
    tool.run(args, &ctx()).await
}

#[tokio::test]
async fn a_server_without_the_capabilities_is_not_asked_and_offers_nothing() {
    let site = site(None).await;
    let manager = start(&site).await;
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());
    assert!(resource_tool(&manager).is_none());
    assert!(manager.resources().is_empty());
    let offers = manager.offers();
    assert!(offers.prompts().is_empty() && offers.resources().is_empty());
    let lines = site.log.lines();
    assert!(!lines.iter().any(|l| l.starts_with("list ")), "{lines:?}");
    // The user is told; nothing is asked of the server.
    let attached = offers.attach("see @demo:memo://readme", 1000).await;
    assert!(matches!(attached.events[..], [Event::Warning { .. }]));
    assert!(reads(&site).is_empty());
}

#[tokio::test]
async fn the_model_lists_and_reads_resources() {
    let site = site(Some(0)).await;
    let manager = start(&site).await;
    let status = &manager.status()[0];
    assert_eq!(status.resource_count, RESOURCES);
    assert_eq!(status.prompt_count, PROMPTS);
    assert_eq!(status.tool_count, 11);
    let tool = resource_tool(&manager).unwrap();
    let schema = tool.spec().parameters;
    assert_eq!(schema["properties"]["server"]["enum"], json!(["demo"]));

    let list = json!({"server": "demo"});
    assert_eq!(tool.risk(&list, &ctx()), Risk::ReadOnly);
    assert_eq!(tool.decided_as(&list), None);
    let listed = tool.run(list, &ctx()).await.text;
    for part in [
        "\nmemo://readme | Readme | text/plain\n",
        "\ntemplate memo://note/{id} | Note",
        "| Two lines \\x1b[2J",
    ] {
        assert!(listed.contains(part), "{listed}");
    }
    assert!(!listed.contains('\x1b'), "{listed}");
    assert!(reads(&site).is_empty());

    let args = json!({"server": "demo", "address": "memo://readme"});
    assert_eq!(tool.risk(&args, &ctx()), Risk::Network);
    let name = tool.decided_as(&args);
    assert_eq!(name.as_deref(), Some("mcp__demo__read_resource"));
    assert_eq!(tool.summary(&args, &ctx()), "demo:memo://readme");
    let output = read(&tool, "memo://readme").await;
    assert_eq!(output.status, ToolOutcome::Ok);
    let expected = format!(
        "<mcp_resource server=\"demo\" address=\"memo://readme\">\n{README_TEXT}\n</mcp_resource>"
    );
    assert_eq!(output.text, expected);
    // One made from the template: not in the list.
    assert!(read(&tool, "memo://note/7").await.text.contains("note 7"));
    // An address goes to the server as it is, also one of a file.
    let file = read(&tool, "file:///etc/hosts").await;
    assert_eq!(file.status, ToolOutcome::Error);
    assert!(file.text.contains("no such resource"), "{}", file.text);
    let read = ["memo://readme", "memo://note/7", "file:///etc/hosts"];
    assert_eq!(reads(&site), read.map(|address| format!("read {address}")));
}

#[tokio::test]
async fn bytes_are_refused_and_a_big_text_is_cut() {
    let site = site(Some(0)).await;
    let manager = start(&site).await;
    let tool = resource_tool(&manager).unwrap();
    let picture = read(&tool, "memo://picture").await;
    assert_eq!(picture, ToolOutput::picture("demo:memo://picture"));
    for (address, mime) in [
        ("memo://blob", "application/octet-stream"),
        ("memo://report.pdf", "application/pdf"),
    ] {
        let refused = read(&tool, address).await;
        assert_eq!(refused.status, ToolOutcome::Error, "{address}");
        assert!(refused.text.contains(mime), "{}", refused.text);
        assert!(refused.display.unwrap().contains("не текст"));
    }
    let big = read(&tool, "memo://big").await;
    let max = ctx().limits.max_output_chars;
    let chars = big.text.chars().count();
    assert!(chars < max + 200 && chars < BIG_CHARS, "{chars}");
    assert!(big.text.contains("characters omitted"));
    // The server cannot end its own mark.
    let hostile = read(&tool, "memo://hostile").await.text;
    assert_eq!(hostile.matches("</mcp_resource>").count(), 1, "{hostile}");
}

#[tokio::test]
async fn a_call_for_an_unknown_server_is_refused_without_a_question() {
    let site = site(Some(0)).await;
    let manager = start(&site).await;
    let tool = resource_tool(&manager).unwrap();
    let other = json!({"server": "other", "address": "a"});
    for args in [other, json!({}), Value::Null] {
        let refused = tool.precheck(&args, &ctx()).await.unwrap();
        assert!(refused.text.contains("demo"), "{}", refused.text);
    }
    let known = json!({"server": "demo", "address": "memo://readme"});
    assert_eq!(tool.precheck(&known, &ctx()).await, None);
}

#[tokio::test]
async fn the_resources_a_message_names_are_attached() {
    let site = site(Some(0)).await;
    let manager = start(&site).await;
    let offers = manager.offers();
    let text = "Compare @demo:memo://readme, @demo:memo://note/1. and a@demo:x @other:y";
    let attached = offers.attach(text, 1000).await;
    assert_eq!(reads(&site), ["read memo://readme", "read memo://note/1"]);
    assert!(attached.text.contains(README_TEXT) && attached.text.contains("note 1"));
    let shown = |event: &Event| match event {
        Event::Notice { message } => message.clone(),
        other => panic!("{other:?}"),
    };
    let notices: Vec<String> = attached.events.iter().map(shown).collect();
    assert_eq!(notices.len(), 2);
    assert!(notices[0].contains("demo:memo://readme"), "{notices:?}");

    let big = offers.attach("@demo:memo://big", 1000).await;
    assert!(big.text.chars().count() < 1200);
    assert!(shown(&big.events[0]).contains("середина пропущена"));

    let refused = offers.attach("@demo:memo://picture", 1000).await;
    let [Event::Warning { message }] = &refused.events[..] else {
        panic!("{refused:?}");
    };
    assert!(message.contains("картинка"), "{message}");
    assert!(refused.text.contains("was not read"), "{}", refused.text);

    let words: Vec<String> = (0..7).map(|n| format!("@demo:memo://note/{n}")).collect();
    let many = offers.attach(&words.join(" "), 1000).await;
    assert_eq!(many.text.matches("</mcp_resource>").count(), 5);
    assert!(matches!(many.events.last(), Some(Event::Warning { .. })));
    assert_eq!(offers.attach("no names", 1000).await.text, "");
}

/// More than is taken: the lists are cut with one warning each, and the rest works by address.
#[tokio::test]
async fn long_lists_are_cut() {
    let site = site(Some(5000)).await;
    let manager = start(&site).await;
    let status = &manager.status()[0];
    assert!(status.more_resources);
    // The address with control characters is left out of the first ones; the template stays.
    assert_eq!(status.resource_count, MAX_RESOURCES);
    assert_eq!(status.prompt_count, MAX_PROMPTS);
    let warnings = manager.warnings().join("\n");
    assert_eq!(warnings.matches("слишком много").count(), 2, "{warnings}");
    assert!(warnings.contains("недопустимым"), "{warnings}");
    let asked = site.log.lines();
    let pages = asked.iter().filter(|line| *line == "list resources");
    assert_eq!(pages.count(), 2, "no more pages than are needed");
    let tool = resource_tool(&manager).unwrap();
    let list = tool.run(json!({"server": "demo"}), &ctx()).await.text;
    assert!(list.lines().count() < 250, "{list}");
    assert!(list.contains("there are more"), "{list}");
}

async fn prompt(manager: &McpManager, name: &str, args: &str) -> Result<PromptText, String> {
    let call = Invocation {
        name: name.to_owned(),
        args: args.to_owned(),
    };
    manager.offers().prompt(&call).await
}

#[tokio::test]
async fn a_prompt_gives_its_messages_as_one_text() {
    let site = site(Some(0)).await;
    let manager = start(&site).await;
    let prompts = manager.offers().prompts();
    assert_eq!(prompts[0].name, "demo:review");
    assert_eq!(prompts[0].args, "<file> [focus]");
    let odd = prompts.last().unwrap();
    assert_eq!(odd.name, "demo:odd__[2Jname");
    assert_eq!(odd.about, "Two lines \\x07");
    assert!(prompt(&manager, &odd.name, "").await.is_ok());

    let review = prompt(&manager, "demo:Review", "a.rs  the names").await;
    let review = review.unwrap();
    assert_eq!(review.first_line, "Review a.rs, focus: the names");
    for part in [
        "server=\"demo\" name=\"review\"",
        "Review a.rs, focus: the names\n",
        "> Which rules?",
        "address=\"memo://rules\">\nRule one\n",
    ] {
        assert!(review.text.contains(part), "{}", review.text);
    }
    assert!(review.warnings.is_empty());

    let missing = prompt(&manager, "demo:review", " ").await.unwrap_err();
    assert!(missing.ends_with(" /demo:review <file> [focus]"));
    let picture = prompt(&manager, "demo:picture", "").await.unwrap_err();
    assert!(picture.contains("картинка"), "{picture}");
    let huge = prompt(&manager, "demo:huge", "").await.unwrap();
    assert!(huge.text.chars().count() < BIG_CHARS / 2);
    assert_eq!(huge.warnings.len(), 1);
    assert!(prompt(&manager, "demo:other", "").await.is_err());
    let log = site.log.lines();
    let asked = log.iter().filter(|line| *line == "prompt review");
    // Nothing is asked without an argument.
    assert_eq!(asked.count(), 1, "{log:?}");
}
