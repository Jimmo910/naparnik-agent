//! Resources and prompts of a server: the lists with their limits, the tool of the model, the words
//! `@server:address` and the prompts.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::config::{
    EnvTemplate, FilePins, McpServerConfig, McpServerName, McpSource, McpTransport,
};
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::server_offers::PromptText;
use naparnik_core::tool::{MCP_RESOURCE_TOOL, Tool, ToolContext, ToolOutcome, ToolOutput};
use naparnik_core::workmate::{Catalog, Invocation};
use naparnik_mcp::{
    MAX_ARGUMENTS, MAX_PROMPTS, MAX_RESOURCES, MAX_SCHEMA_CHARS, MAX_TOOLS_PER_SERVER, McpManager,
    McpServerState, McpStartOptions,
};
use naparnik_testkit::mcp::offers::{BIG_CHARS, ERROR_TEXT, PAGE, README_TEXT, SLOW_RESOURCE};
use naparnik_testkit::mcp::{McpHttpServer, McpScript, OfferLists};
use rmcp::model::PromptArgument;
use serde_json::{Value, json};

/// The usable resources and the template of the server.
const RESOURCES: usize = 7;
const PROMPTS: usize = 6;

async fn site(offers: Option<usize>) -> McpHttpServer {
    let script = McpScript {
        offers,
        ..McpScript::default()
    };
    McpHttpServer::scripted(script).await.unwrap()
}

/// The server `demo` at the address of `site`.
async fn start(site: &McpHttpServer) -> McpManager {
    start_within(site, Duration::from_secs(30)).await
}

/// [`start`] with this `tool_timeout`.
async fn start_within(site: &McpHttpServer, tool_timeout: Duration) -> McpManager {
    start_with(site, tool_timeout, BTreeMap::new()).await
}

/// [`start_within`] with these headers.
async fn start_with(
    site: &McpHttpServer,
    tool_timeout: Duration,
    headers: BTreeMap<String, EnvTemplate>,
) -> McpManager {
    start_server(server(site, tool_timeout, headers)).await
}

/// The settings of the server `demo` at the address of `site`.
fn server(
    site: &McpHttpServer,
    tool_timeout: Duration,
    headers: BTreeMap<String, EnvTemplate>,
) -> McpServerConfig {
    McpServerConfig {
        name: McpServerName::try_from("demo".to_owned()).unwrap(),
        source: McpSource::User,
        transport: McpTransport::Http {
            url: site.url.clone(),
            headers,
            oauth_client_id: None,
        },
        enabled: true,
        startup_timeout: Duration::from_secs(30),
        tool_timeout,
        tools_allow: None,
        tools_deny: Vec::new(),
    }
}

async fn start_server(config: McpServerConfig) -> McpManager {
    let options = McpStartOptions {
        project_root: std::env::temp_dir(),
        project_trusted: false,
        trust_changed: false,
        env: Arc::new(HashMap::<String, String>::new()),
        trusted_files: FilePins::new(),
        sandbox: Arc::new(CommandSandbox::off()),
        hidden_env: Vec::new(),
        proxy: Arc::default(),
        renewals: naparnik_mcp::Renewals::default(),
    };
    let servers = [(config.name.clone(), config)].into_iter().collect();
    McpManager::start(&servers, options).await
}

/// Whether the lists of resources and of prompts are still being read.
fn reading(manager: &McpManager) -> (bool, bool) {
    let reading = manager.status()[0].reading;
    (reading.resources, reading.prompts)
}

/// Until the lists are read, which a start does not wait for if they take long; what is wrong with them.
async fn notes_of_lists(manager: &McpManager) -> String {
    manager.lists_read().await;
    assert_eq!(reading(manager), (false, false));
    manager.status()[0].notes.join("\n")
}

/// More resources and prompts than a start waits for: fifteen seconds of pages.
async fn slow_site(quick_prompts: bool) -> McpHttpServer {
    let script = McpScript {
        offers: Some(SLOW_EXTRA),
        page_size: Some(2),
        page_delay: Duration::from_millis(1500),
        quick_prompts,
        ..McpScript::default()
    };
    McpHttpServer::scripted(script).await.unwrap()
}

/// Ten pages of two with the others.
const SLOW_EXTRA: usize = 13;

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
    assert_eq!(name.as_deref(), Some("mcp__demo__:read_mcp_resource"));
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
    let known = |address: &str| json!({"server": "demo", "address": address});
    let readme = known("memo://readme");
    assert_eq!(tool.precheck(&readme, &ctx()).await, None);
    // The rules and the question see an address whole or not at all.
    let long = format!("memo://{}", "a".repeat(1000));
    assert_eq!(tool.precheck(&known(&long), &ctx()).await, None);
    assert_eq!(tool.summary(&known(&long), &ctx()), format!("demo:{long}"));
    for address in ["memo://a\nb", &"a".repeat(3000)] {
        let refused = tool.precheck(&known(address), &ctx()).await;
        assert_eq!(refused.unwrap().status, ToolOutcome::Error);
        assert!(tool.summary(&known(address), &ctx()).chars().count() <= 200);
    }
}

/// `text` holds the first line of the long error of the server, on one short line.
fn assert_short(text: &str) {
    assert!(text.contains(ERROR_TEXT), "{text}");
    assert!(!text.contains('\n'), "{text}");
    assert!(text.chars().count() < 700, "{}", text.chars().count());
}

#[tokio::test]
async fn an_error_of_a_server_is_one_short_line_wherever_it_goes() {
    let site = site(Some(0)).await;
    let manager = start(&site).await;
    let output = read(&resource_tool(&manager).unwrap(), "memo://error").await;
    assert_eq!(output.status, ToolOutcome::Error);
    assert_short(&output.text);
    assert_short(&output.display.unwrap());
    let attached = manager.offers().attach("@demo:memo://error", 1000).await;
    let [Event::Warning { message }] = &attached.events[..] else {
        panic!("{attached:?}");
    };
    assert_short(message);
    assert!(attached.text.chars().count() < 800, "{}", attached.text);
    let refused = prompt(&manager, "demo:error", "").await;
    assert_short(&refused.unwrap_err());

    let broken = scripted(OfferLists::Broken, 0).await;
    let manager = start(&broken).await;
    let warnings = manager.warnings();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    for text in warnings.iter().chain(&manager.status()[0].notes) {
        assert_short(text);
    }
}

async fn scripted(lists: OfferLists, extra: usize) -> McpHttpServer {
    let script = McpScript {
        offers: Some(extra),
        lists,
        ..McpScript::default()
    };
    McpHttpServer::scripted(script).await.unwrap()
}

/// The capability counts, not the list: a known address is asked for.
#[tokio::test]
async fn a_server_that_lists_no_resources_is_read_by_address() {
    for (lists, said) in [
        (OfferLists::Empty, "none listed"),
        (OfferLists::Broken, "did not give this list"),
    ] {
        let site = scripted(lists, 0).await;
        let manager = start(&site).await;
        assert_eq!(manager.status()[0].resource_count, 0);
        let tool = resource_tool(&manager).unwrap();
        let list = tool.run(json!({"server": "demo"}), &ctx()).await;
        assert!(list.text.contains(said), "{}", list.text);
        // Whether the mark is a part of the address nobody can say without the list.
        let marked = manager.offers().attach("@demo:memo://note/1!", 1000).await;
        assert!(marked.text.contains("note 1"), "{marked:?}");
        let doubted = format!("{:?}", marked.events).contains("в кавычки");
        assert_eq!(doubted, lists == OfferLists::Broken, "{marked:?}");
        let known = json!({"server": "demo", "address": "memo://readme"});
        assert_eq!(tool.precheck(&known, &ctx()).await, None);
        let output = read(&tool, "memo://readme").await;
        assert!(output.text.contains(README_TEXT), "{}", output.text);
        let attached = manager.offers().attach("@demo:memo://readme", 1000).await;
        assert!(attached.text.contains(README_TEXT), "{attached:?}");
        assert!(manager.resources()[0].resources.is_empty());
    }
}

/// A list whose second page fails: the first one stays, and `/mcp` says that it is not all.
#[tokio::test]
async fn an_incomplete_list_is_kept_and_named() {
    let site = scripted(OfferLists::BrokenLater, 800).await;
    let manager = start(&site).await;
    let status = &manager.status()[0];
    // Without the one with a bad address, with the template.
    assert_eq!(status.resource_count, PAGE);
    assert!(status.more_resources && status.more_prompts);
    let notes = status.notes.join("\n");
    assert!(
        notes.contains("список ресурсов неполный: ") && notes.contains(ERROR_TEXT),
        "{notes}"
    );
    // Enough prompts came with the first page: the next one, which would fail, is not asked for.
    assert_eq!(status.prompt_count, MAX_PROMPTS);
    let log = site.log.lines();
    let pages = |list: &str| log.iter().filter(|line| *line == list).count();
    assert_eq!((pages("list resources"), pages("list prompts")), (2, 1));
}

/// Ten pages that come in time each, but not within the time of one page all together. The start does not
/// wait for all of them: the rest is read while the server is used. Until then a list is not empty but
/// unknown: a prompt and the list for the model wait for it.
#[tokio::test]
async fn a_long_list_of_slow_pages_is_read_whole() {
    let site = slow_site(false).await;
    let manager = start(&site).await;
    assert_eq!(reading(&manager), (true, true));
    assert!(manager.resources()[0].reading);
    let output = read(&resource_tool(&manager).unwrap(), "memo://readme").await;
    assert_eq!(output.status, ToolOutcome::Ok, "{}", output.text);

    let catalog = Catalog::default().with_offers(manager.offers());
    assert!(catalog.has_prompt("demo:Review") && catalog.has_prompt("demo:other"));
    assert!(!catalog.has_prompt("other:review") && !catalog.has_prompt("review"));
    let tool = resource_tool(&manager).unwrap();
    let ctx = ctx();
    let (review, other, listed) = tokio::join!(
        prompt(&manager, "demo:Review", "a.rs"),
        prompt(&manager, "demo:other", ""),
        tool.run(json!({"server": "demo"}), &ctx),
    );
    assert_eq!(review.unwrap().first_line, "Review a.rs, focus: -");
    assert!(other.unwrap_err().contains("нет такого запроса"));
    assert!(
        listed.text.contains("\nmemo://readme | "),
        "{}",
        listed.text
    );
    assert!(!listed.text.contains("still"), "{}", listed.text);

    let notes = notes_of_lists(&manager).await;
    assert!(!notes.contains("неполный"), "{notes}");
    let status = &manager.status()[0];
    assert!(!status.more_resources && !status.more_prompts);
    assert_eq!(status.resource_count, RESOURCES + SLOW_EXTRA);
    assert_eq!(status.prompt_count, PROMPTS + SLOW_EXTRA);
    assert_eq!(status.tool_count, 11);
    assert!(!catalog.has_prompt("demo:other"));
}

/// Slow resources hold up no prompts. Whoever waits for a list does so as long as a call may take, and
/// is told then that the list is not complete, not that it is empty.
#[tokio::test]
async fn a_list_that_is_still_being_read_is_not_taken_for_an_empty_one() {
    let (quick, slow) = (slow_site(true).await, slow_site(false).await);
    let second = Duration::from_secs(1);
    let (quick, slow) = tokio::join!(start_within(&quick, second), start_within(&slow, second));
    assert_eq!(reading(&quick), (true, false));
    assert_eq!(quick.status()[0].prompt_count, PROMPTS + SLOW_EXTRA);

    let tool = resource_tool(&slow).unwrap();
    let ctx = ctx();
    let (refused, listed) = tokio::join!(
        prompt(&slow, "demo:review", "a.rs"),
        tool.run(json!({"server": "demo"}), &ctx),
    );
    let refused = refused.unwrap_err();
    assert!(
        refused.contains("список запросов ещё читается"),
        "{refused}"
    );
    assert!(
        listed.text.contains("still sending this list"),
        "{}",
        listed.text
    );
    assert!(!listed.text.contains("none listed"), "{}", listed.text);
}

/// A page that does not come ends the list. What came before it is kept, of the tools too.
#[tokio::test]
async fn a_page_that_does_not_come_leaves_the_ones_before_it() {
    let script = McpScript {
        offers: Some(0),
        lists: OfferLists::StalledLater,
        tool_lists: OfferLists::StalledLater,
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let mut config = server(&site, Duration::from_secs(30), BTreeMap::new());
    config.startup_timeout = Duration::from_secs(4);
    let manager = start_server(config).await;
    let notes = notes_of_lists(&manager).await;
    let status = &manager.status()[0];
    assert_eq!(status.state, McpServerState::Running);
    assert_eq!((status.tool_count, status.resource_count), (11, RESOURCES));
    assert_eq!(status.prompt_count, PROMPTS);
    assert!(status.more_resources && status.more_prompts);
    for part in [
        "список инструментов неполный: ",
        "список ресурсов неполный: сервер не ответил за 5 с",
        "список шаблонов адресов неполный: ",
        "список запросов неполный: сервер не ответил за 5 с",
    ] {
        assert!(notes.contains(part), "{notes}");
    }
}

/// A server that gives the same page again and again: each entry counts once, and the reading ends.
#[tokio::test]
async fn a_list_that_repeats_itself_counts_once() {
    let script = McpScript {
        offers: Some(0),
        lists: OfferLists::Repeating,
        tool_lists: OfferLists::Repeating,
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let manager = start(&site).await;
    let notes = notes_of_lists(&manager).await;
    let status = &manager.status()[0];
    assert_eq!((status.tool_count, status.resource_count), (11, RESOURCES));
    assert_eq!(status.prompt_count, PROMPTS);
    assert_eq!(notes.matches("не закончил его за 100 страниц").count(), 4);
    assert!(!notes.contains("слишком много"), "{notes}");
    assert!(notes.contains("недопустимым адресом: 1 "), "{notes}");
    let warnings = manager.warnings().join("\n");
    assert!(!warnings.contains("имена совпали"), "{warnings}");
    let log = site.log.lines();
    let pages = log.iter().filter(|line| *line == "list resources");
    assert_eq!(pages.count(), 100);
}

/// The second page of the tools does not come: the start waits for it no longer than for a page.
#[tokio::test]
async fn a_page_of_tools_that_does_not_come_does_not_use_up_the_start() {
    let script = McpScript {
        tool_lists: OfferLists::StalledLater,
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let started = std::time::Instant::now();
    let manager = start(&site).await;
    // The start timeout is 30 seconds.
    assert!(started.elapsed() < Duration::from_secs(15));
    let status = &manager.status()[0];
    assert_eq!(
        (status.state.clone(), status.tool_count),
        (McpServerState::Running, 11)
    );
    let notes = status.notes.join("\n");
    let why = "список инструментов неполный: сервер не ответил за 5 с";
    assert!(notes.contains(why), "{notes}");
}

/// Enough tools came with the first page: the next one, which would fail, is not asked for. Those that
/// the settings leave out do not count, nor does one with too big a schema.
#[tokio::test]
async fn the_list_of_tools_ends_when_there_are_enough() {
    let script = McpScript {
        extra_tools: 800,
        tool_lists: OfferLists::BrokenLater,
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let manager = start(&site).await;
    let status = &manager.status()[0];
    assert_eq!(status.tool_count, MAX_TOOLS_PER_SERVER);
    let notes = status.notes.join("\n");
    assert!(!notes.contains("неполный"), "{notes}");
    assert!(notes.contains("взяты первые 100"), "{notes}");

    let script = McpScript {
        extra_tools: 800,
        schema_chars: Some(MAX_SCHEMA_CHARS + 1),
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let mut config = server(&site, Duration::from_secs(30), BTreeMap::new());
    // On the second page.
    config.tools_allow = Some(vec!["extra_799".to_owned(), "huge".to_owned()]);
    let manager = start_server(config).await;
    let names: Vec<String> = manager.tools().iter().map(|t| t.spec().name).collect();
    assert_eq!(names, ["mcp__demo__extra_799"]);
    let dropped = "пропущено инструментов: 1 ";
    assert_eq!(manager.warnings().len(), 1);
    assert!(manager.warnings()[0].contains(dropped));
    assert!(manager.status()[0].notes.join("\n").contains(dropped));
}

#[tokio::test]
async fn names_that_collide_are_shown_in_status_and_once_at_start() {
    let script = McpScript {
        duplicates: true,
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let manager = start(&site).await;
    let notes = &manager.status()[0].notes;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("a/b") && notes[0].contains("a_b"));
    assert_eq!(manager.warnings().len(), 1);
    assert!(manager.warnings()[0].ends_with(&notes[0]));
}

#[tokio::test]
async fn dropped_tool_names_share_one_line_in_status_and_at_start() {
    let tool = |name| rmcp::model::Tool::new(name, "Demo", Arc::new(serde_json::Map::new()));
    let script = McpScript {
        tools: Some(vec![tool("one__two"), tool("one\n\ttwo")]),
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let manager = start(&site).await;
    for line in [&manager.status()[0].notes[0], &manager.warnings()[0]] {
        assert!(line.ends_with("one two"), "{line:?}");
        assert!(!line.contains(['\n', '\t']), "{line:?}");
    }
}

/// A server that spells one command in many ways: they count as one, and the prompt behind them is there.
#[tokio::test]
async fn prompts_with_one_command_count_once() {
    let spelled = |n: usize| {
        let letters = "abcdefg".chars().enumerate();
        let name = letters.map(|(at, letter)| {
            if (n >> at) & 1 == 0 {
                letter
            } else {
                letter.to_ascii_uppercase()
            }
        });
        let name: String = name.collect();
        rmcp::model::Prompt::new(name, None::<String>, None)
    };
    let script = McpScript {
        offers: Some(0),
        prompts: (0..MAX_PROMPTS + 10).map(spelled).collect(),
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let manager = start(&site).await;
    let status = &manager.status()[0];
    assert_eq!(status.prompt_count, PROMPTS + 1);
    assert!(!status.more_prompts);
    let notes = status.notes.join("\n");
    assert!(notes.contains("как у другого запроса: 109"), "{notes}");
    let prompts = manager.offers().prompts();
    assert_eq!(prompts[0].name, "demo:abcdefg");
    assert!(prompt(&manager, "demo:REVIEW", "a.rs").await.is_ok());
}

/// A punctuation mark at the end of an address without quotes is taken the same way before and after the
/// list has come: whoever names such an address waits for it, and nobody else does.
#[tokio::test]
async fn the_end_of_an_address_does_not_depend_on_the_time() {
    let script = McpScript {
        offers: Some(SLOW_EXTRA),
        page_size: Some(2),
        page_delay: Duration::from_millis(1500),
        last_resources: vec![rmcp::model::Resource::new("memo://note/9!", "Loud")],
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let hasty = start_within(&site, Duration::from_secs(1));
    let (manager, hasty) = tokio::join!(start(&site), hasty);
    assert_eq!((reading(&manager).0, reading(&hasty).0), (true, true));
    let refused = hasty.offers().attach("@demo:memo://note/3.", 1000).await;
    let [Event::Warning { message }] = &refused.events[..] else {
        panic!("{refused:?}");
    };
    assert!(message.contains("Возьмите адрес в кавычки"), "{message}");
    assert!(reads(&site).is_empty());

    let offers = manager.offers();
    let clear = "@demo:memo://note/1 @\"demo:memo://note/2.\"";
    offers.attach(clear, 1000).await;
    assert!(reading(&manager).0, "nothing was to be waited for");
    let text = "@demo:memo://note/9! and @demo:memo://note/8!";
    offers.attach(text, 1000).await;
    assert!(!reading(&manager).0);
    offers.attach(text, 1000).await;
    let read = ["1", "2.", "9!", "8", "9!", "8"].map(|n| format!("read memo://note/{n}"));
    assert_eq!(reads(&site), read);
}

/// The list did not come or the server is not there: what the user has typed is a command all the same, and
/// one plain line says why it does not work.
#[tokio::test]
async fn a_prompt_of_a_server_that_gave_no_list_is_no_plain_text() {
    let broken = scripted(OfferLists::Broken, 0).await;
    let gone = site(Some(0)).await;
    let mut off = server(&gone, Duration::from_secs(30), BTreeMap::new());
    let of_nobody = server(&gone, Duration::from_secs(30), BTreeMap::new());
    drop(gone);
    off.enabled = false;
    for (manager, why) in [
        (start(&broken).await, "список не полон: не удалось получить"),
        (start_server(of_nobody).await, "сервер MCP demo - ошибка: "),
        (start_server(off).await, "сервер MCP demo - выключен"),
    ] {
        let catalog = Catalog::default().with_offers(manager.offers());
        assert!(catalog.has_prompt("demo:review"), "{why}");
        assert!(!catalog.has_prompt("other:review"));
        let refused = prompt(&manager, "demo:review", "a.rs").await.unwrap_err();
        assert!(refused.contains(why), "{refused}");
        assert!(!refused.contains('\n'), "{refused}");
    }
}

/// A server for documents only: it says nothing of tools and does not know the request for them.
#[tokio::test]
async fn a_server_without_tools_offers_the_rest() {
    let script = McpScript {
        offers: Some(0),
        no_tools: true,
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let manager = start(&site).await;
    let status = &manager.status()[0];
    assert_eq!(status.state, McpServerState::Running);
    assert_eq!((status.tool_count, status.prompt_count), (0, PROMPTS));
    let tool = resource_tool(&manager).unwrap();
    let output = read(&tool, "memo://readme").await;
    assert!(output.text.contains(README_TEXT), "{}", output.text);
    assert!(prompt(&manager, "demo:review", "a.rs").await.is_ok());
}

/// A prompt is offered with its own arguments or not at all.
#[tokio::test]
async fn a_prompt_with_too_many_arguments_is_left_out() {
    let with_arguments = |name: &str, count: usize| {
        let argument = |n| PromptArgument::new(format!("a{n}")).with_required(true);
        let arguments: Vec<_> = (0..count).map(argument).collect();
        rmcp::model::Prompt::new(name, None::<String>, Some(arguments))
    };
    let script = McpScript {
        offers: Some(0),
        prompts: vec![
            with_arguments("most", MAX_ARGUMENTS),
            with_arguments("wide", MAX_ARGUMENTS + 1),
        ],
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let manager = start(&site).await;
    let prompts = manager.offers().prompts();
    assert_eq!(prompts[0].name, "demo:most");
    assert!(prompts.iter().all(|p| p.name != "demo:wide"));
    let notes = manager.status()[0].notes.join("\n");
    assert!(notes.contains("больше 20 аргументов: wide"), "{notes}");
    assert!(manager.warnings().iter().any(|w| w.contains("wide")));
}

/// A server that writes its own key into the lists does not get it onto the screen or to the model. What
/// is sent back to it stays whole.
#[tokio::test]
async fn the_lists_of_a_server_show_no_secret_of_it() {
    const KEY: &str = "fake-key-of-demo";
    let said = |what: &str| format!("{what} {KEY}");
    let argument = PromptArgument::new(said("argument")).with_required(true);
    let mut resource = rmcp::model::Resource::new("memo://note/0", said("name"));
    resource.mime_type = Some(said("type"));
    let script = McpScript {
        offers: Some(0),
        resources: vec![resource],
        prompts: vec![rmcp::model::Prompt::new(
            said("prompt"),
            Some(said("about")),
            Some(vec![argument]),
        )],
        ..McpScript::default()
    };
    let site = McpHttpServer::scripted(script).await.unwrap();
    let headers = BTreeMap::from([("X-Key".to_owned(), EnvTemplate::new(KEY))]);
    let manager = start_with(&site, Duration::from_secs(30), headers).await;
    let offers = manager.offers();
    let tool = resource_tool(&manager).unwrap();
    let list = tool.run(json!({"server": "demo"}), &ctx()).await.text;
    assert!(
        list.contains("memo://note/0 | name *** | type ***"),
        "{list}"
    );
    let command = &offers.prompts()[0];
    assert_eq!(command.name, "demo:prompt_***");
    assert_eq!(command.args, "<argument ***>");
    assert_eq!(command.about, "about ***");
    let shown = format!("{:?}{:?}", manager.resources(), offers.resources());
    assert!(!shown.contains(KEY), "{shown}");
    // The server gets its own name of the prompt.
    let _ = prompt(&manager, &command.name, "a").await;
    wait_for(&site, &format!("prompt {}", said("prompt"))).await;
}

/// The time of a tool call bounds a reading and a prompt; the server is told that nobody waits.
#[tokio::test]
async fn a_server_that_does_not_answer_is_left_in_time() {
    let site = site(Some(0)).await;
    let manager = start_within(&site, Duration::from_secs(1)).await;
    let output = read(&resource_tool(&manager).unwrap(), SLOW_RESOURCE).await;
    assert_eq!(output.status, ToolOutcome::Timeout);
    assert!(output.display.unwrap().contains("не ответил за 1 с"));
    let refused = prompt(&manager, "demo:slow", "").await.unwrap_err();
    assert!(refused.contains("не ответил за 1 с"), "{refused}");
    wait_for(&site, "cancelled read").await;
    wait_for(&site, "cancelled prompt").await;
}

/// The user stops a reading of the model, of a message, and a prompt.
#[tokio::test]
async fn what_the_user_stops_is_cancelled_at_the_server() {
    let site = site(Some(0)).await;
    let manager = start(&site).await;
    let tool = resource_tool(&manager).unwrap();
    let (ctx, args) = (ctx(), json!({"server": "demo", "address": SLOW_RESOURCE}));
    let stop = async {
        wait_for(&site, &format!("read {SLOW_RESOURCE}")).await;
        ctx.cancel.cancel();
    };
    let (output, ()) = tokio::join!(tool.run(args, &ctx), stop);
    assert_eq!(output.status, ToolOutcome::Error);
    wait_for(&site, "cancelled read").await;

    let offers = manager.offers();
    tokio::select! {
        answer = prompt(&manager, "demo:slow", "") => panic!("{answer:?}"),
        () = wait_for(&site, "prompt slow") => {}
    }
    wait_for(&site, "cancelled prompt").await;
    let text = format!("@demo:{SLOW_RESOURCE}");
    let line = format!("read {SLOW_RESOURCE}");
    tokio::select! {
        answer = offers.attach(&text, 1000) => panic!("{answer:?}"),
        () = wait_for_all(&site, &line, 2) => {}
    }
    wait_for_all(&site, "cancelled read", 2).await;
}

async fn wait_for(site: &McpHttpServer, line: &str) {
    wait_for_all(site, line, 1).await;
}

/// Until the server has logged `line` so many times.
async fn wait_for_all(site: &McpHttpServer, line: &str, times: usize) {
    let start = std::time::Instant::now();
    while site.log.lines().iter().filter(|l| *l == line).count() < times {
        assert!(start.elapsed() < Duration::from_secs(20), "no {line}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// What is no address stays in the message, and no server is asked for it.
#[tokio::test]
async fn text_behind_a_forgotten_quote_goes_to_no_server() {
    let site = site(Some(0)).await;
    let manager = start(&site).await;
    let offers = manager.offers();
    let text = "Look at @\"demo:memo://note/1 and the list:\nfirst\n\"second\"";
    let attached = offers.attach(text, 1000).await;
    assert_eq!((attached.text.as_str(), attached.events.len()), ("", 0));
    let long = format!("@demo:{}", "a".repeat(3000));
    let long = offers.attach(&long, 1000).await;
    let [Event::Warning { message }] = &long.events[..] else {
        panic!("{long:?}");
    };
    assert!(message.contains("длиннее 2000"), "{message}");
    assert!(message.chars().count() < 400, "{message}");
    assert!(reads(&site).is_empty());
    // Quotes keep the end of an address.
    let text = "@\"demo:memo://note/1!\" @demo:memo://note/1!";
    offers.attach(text, 1000).await;
    assert_eq!(reads(&site), ["read memo://note/1!", "read memo://note/1"]);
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
