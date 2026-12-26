//! Streamable HTTP transport against the in-process scripted server, and the exact tool
//! definition sent to Naparnik for an MCP tool.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, HashMap};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_api::{ClientTool, OutgoingMessage};
use naparnik_core::config::{
    EnvTemplate, FilePins, McpServerConfig, McpServerName, McpSource, McpTransport,
};
use naparnik_core::protocol::Risk;
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::tool::{ToolContext, ToolOutcome, ToolRegistry};
use naparnik_mcp::{MAX_DESCRIPTION_CHARS, McpManager, McpServerState, McpStartOptions};
use naparnik_testkit::mcp::{McpHttpServer, described_description, described_schema};
use serde_json::{Value, json};

fn http_server(name: &str, url: &str, headers: &[(&str, &str)]) -> McpServerConfig {
    McpServerConfig {
        name: McpServerName::try_from(name.to_owned()).unwrap(),
        source: McpSource::User,
        transport: McpTransport::Http {
            url: url.to_owned(),
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), EnvTemplate::new(*v)))
                .collect::<BTreeMap<_, _>>(),
            oauth_client_id: None,
        },
        enabled: true,
        startup_timeout: Duration::from_secs(10),
        tool_timeout: Duration::from_secs(60),
        tools_allow: None,
        tools_deny: Vec::new(),
    }
}

async fn start(config: McpServerConfig, env: &[(&str, &str)]) -> McpManager {
    start_in(config, env, false).await
}

async fn start_in(config: McpServerConfig, env: &[(&str, &str)], trusted: bool) -> McpManager {
    let env: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let servers = [(config.name.clone(), config)].into_iter().collect();
    McpManager::start(
        &servers,
        McpStartOptions {
            project_root: std::env::temp_dir(),
            project_trusted: trusted,
            trust_changed: false,
            env: Arc::new(env),
            trusted_files: FilePins::new(),
            sandbox: Arc::new(CommandSandbox::off()),
            hidden_env: Vec::new(),
            proxy: Arc::default(),
            renewals: naparnik_mcp::Renewals::default(),
        },
    )
    .await
}

fn ctx() -> ToolContext {
    ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
}

#[tokio::test]
async fn http_server_lists_and_calls_with_expanded_headers() {
    let server = McpHttpServer::start().await.unwrap();
    let config = http_server(
        "h",
        &server.url,
        &[("Authorization", "Bearer ${MCP_TOKEN}")],
    );
    let manager = start(config, &[("MCP_TOKEN", "tok-123")]).await;
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());

    let status = manager.status();
    assert_eq!(status[0].transport, "http");
    assert_eq!(status[0].state, McpServerState::Running);
    assert_eq!(status[0].tool_count, 11);
    assert_eq!(status[0].pid, None);
    assert!(!format!("{status:?}").contains("tok-123"));

    let echo = manager
        .tools()
        .into_iter()
        .find(|t| t.spec().name == "mcp__h__echo")
        .unwrap();
    let out = echo.run(json!({"text": "через HTTP"}), &ctx()).await;
    assert_eq!(
        (out.status, out.text.as_str()),
        (ToolOutcome::Ok, "через HTTP")
    );
    let fail = manager
        .tools()
        .into_iter()
        .find(|t| t.spec().name == "mcp__h__fail")
        .unwrap();
    assert_eq!(fail.run(json!({}), &ctx()).await.status, ToolOutcome::Error);

    let log = server.log.lines();
    assert!(log.contains(&"call echo".to_owned()), "{log:?}");
    assert!(
        log.contains(&"header authorization: Bearer tok-123".to_owned()),
        "{log:?}"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn unreachable_http_server_is_one_warning() {
    // Nothing listens there. A fixed port below the range the system hands out: a port that was
    // bound and released can go to the server of a test running beside this one.
    let mut config = http_server(
        "gone",
        "http://127.0.0.1:9/mcp",
        &[("X-Key", "${MCP_TOKEN}")],
    );
    config.startup_timeout = Duration::from_secs(5);
    let manager = start(config, &[("MCP_TOKEN", "tok-456")]).await;
    assert_eq!(manager.warnings().len(), 1, "{:?}", manager.warnings());
    assert!(manager.warnings()[0].contains("gone"));
    assert!(!manager.warnings()[0].contains("tok-456"));
    assert!(manager.tools().is_empty());
    assert!(matches!(
        manager.status()[0].state,
        McpServerState::Failed(_)
    ));
}

#[tokio::test]
async fn invalid_http_headers_give_no_retry_hint() {
    let site = McpHttpServer::start().await.unwrap();
    for (name, value, reason) in [
        ("X-Test", "${MISSING}", "MISSING"),
        ("Bad Name", "test", "недопустимый заголовок HTTP"),
        ("X-Test", "bad\nvalue", "недопустимый заголовок HTTP"),
    ] {
        let manager = start(http_server("h", &site.url, &[(name, value)]), &[]).await;
        let McpServerState::Failed(why) = &manager.status()[0].state else {
            panic!("expected a header error for {name}");
        };
        assert!(why.contains(reason), "{why}");
        assert!(!why.contains("Подключиться снова"), "{why}");
        assert!(!manager.warnings()[0].contains("Подключиться снова"));
    }
}

/// Close incoming connections until the upstream server is ready, then forward them.
async fn forward(listener: &tokio::net::TcpListener, upstream: Option<&McpHttpServer>) {
    loop {
        let (mut client, _) = listener.accept().await.unwrap();
        let Some(site) = upstream else { continue };
        let address = site.url.strip_prefix("http://").unwrap();
        let address = address.strip_suffix("/mcp").unwrap();
        let mut server = tokio::net::TcpStream::connect(address).await.unwrap();
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
        });
    }
}

#[tokio::test]
async fn a_session_retries_a_failed_http_start_without_a_sign_in() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let manager = tokio::select! {
        manager = start(http_server("h", &url, &[]), &[]) => manager,
        () = forward(&listener, None) => unreachable!(),
    };
    assert!(manager.warnings()[0].ends_with("Подключиться снова: /mcp"));
    assert!(matches!(
        manager.status()[0].state,
        McpServerState::Failed(_)
    ));
    let site = McpHttpServer::start().await.unwrap();
    let retry = async {
        manager.pick_up_sign_ins().await;
        assert_eq!(manager.status()[0].state, McpServerState::Running);
        let mut tools = manager.tools().into_iter();
        let echo = tools.find(|t| t.spec().name == "mcp__h__echo").unwrap();
        let out = echo.run(json!({"text": "ready"}), &ctx()).await;
        assert_eq!((out.status, out.text.as_str()), (ToolOutcome::Ok, "ready"));
        manager.shutdown().await;
    };
    tokio::select! {
        () = retry => {}
        () = forward(&listener, Some(&site)) => unreachable!(),
    }
}

#[tokio::test]
async fn exact_tool_definition_sent_to_naparnik() {
    let server = McpHttpServer::start().await.unwrap();
    let manager = start(http_server("its", &server.url, &[]), &[]).await;
    let tool = manager
        .tools()
        .into_iter()
        .find(|t| t.spec().name == "mcp__its__described")
        .unwrap();
    let ctx = ctx();
    assert_eq!(tool.risk(&json!({}), &ctx), Risk::Network);
    assert_eq!(
        tool.summary(&json!({"query": "x"}), &ctx),
        r#"{"query":"x"}"#
    );

    let mut registry = ToolRegistry::new();
    for tool in manager.tools() {
        registry.register(tool).unwrap();
    }

    let message = OutgoingMessage::user(None, "x", vec![ClientTool::from(tool.spec())]);
    let sent = serde_json::to_value(&message).unwrap();
    let full = described_description();
    assert!(full.chars().count() > MAX_DESCRIPTION_CHARS);
    let cut: String = full
        .chars()
        .take(MAX_DESCRIPTION_CHARS - 1)
        .collect::<String>()
        + "…";
    assert_eq!(
        sent["tools"][0],
        json!({
            "name": "mcp__its__described",
            "description": cut,
            "parameters": Value::Object(described_schema().as_ref().clone()),
        })
    );
    assert_eq!(
        sent["tools"][0]["parameters"],
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "что искать" },
                "limit": { "type": "integer", "minimum": 1 }
            },
            "required": ["query"],
            "additionalProperties": false
        })
    );
    manager.shutdown().await;
}

/// An HTTP server on localhost gets the roots of a trusted project.
#[tokio::test]
async fn a_local_http_server_gets_the_roots() {
    let server = McpHttpServer::start().await.unwrap();
    let manager = start_in(http_server("h", &server.url, &[]), &[], true).await;
    let roots = manager
        .tools()
        .into_iter()
        .find(|t| t.spec().name == "mcp__h__roots")
        .unwrap();
    let out = roots.run(json!({}), &ctx()).await;
    let lines: Vec<&str> = out.text.lines().collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0], "capability: listChanged=true");
    assert!(lines[1].starts_with("file:///"), "{lines:?}");
    manager.shutdown().await;
}

/// The news of changed roots, as it is written in a request.
const ROOTS_CHANGED: &[u8] = b"notifications/roots/list_changed";

/// An HTTP relay to the server at `upstream` that never answers the news of changed roots; its
/// URL.
fn deaf_relay(upstream: &str) -> String {
    let address = upstream.strip_prefix("http://").unwrap();
    let address = address.strip_suffix("/mcp").unwrap().to_owned();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            relay(client, &TcpStream::connect(&address).unwrap());
        }
    });
    url
}

fn relay(mut client: TcpStream, server: &TcpStream) {
    let mut answers = server.try_clone().unwrap();
    let mut back = client.try_clone().unwrap();
    std::thread::spawn(move || std::io::copy(&mut answers, &mut back));
    let mut requests = server.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut chunk = [0; 4096];
        while let Ok(read @ 1..) = client.read(&mut chunk) {
            let bytes = &chunk[..read];
            let news = bytes
                .windows(ROOTS_CHANGED.len())
                .any(|w| w == ROOTS_CHANGED);
            // Kept from the server, and the connection stays open without an answer.
            if !news && requests.write_all(bytes).is_err() {
                break;
            }
        }
    });
}

/// The servers are told all at once: one that does not answer holds up neither the others nor
/// the caller for its `tool_timeout`.
#[tokio::test]
async fn a_slow_server_does_not_hold_up_the_news_of_the_roots() {
    let slow = McpHttpServer::start().await.unwrap();
    let fast = McpHttpServer::start().await.unwrap();
    // In name order the slow one is first.
    let servers = [
        http_server("a", &deaf_relay(&slow.url), &[]),
        http_server("b", &fast.url, &[]),
    ];
    let servers = servers.map(|s| (s.name.clone(), s));
    let manager = McpManager::start(
        &BTreeMap::from(servers),
        McpStartOptions {
            project_root: std::env::temp_dir(),
            project_trusted: true,
            trust_changed: false,
            env: Arc::new(HashMap::<String, String>::new()),
            trusted_files: FilePins::new(),
            sandbox: Arc::new(CommandSandbox::off()),
            hidden_env: Vec::new(),
            proxy: Arc::default(),
            renewals: naparnik_mcp::Renewals::default(),
        },
    )
    .await;
    assert!(manager.warnings().is_empty(), "{:?}", manager.warnings());

    let started = Instant::now();
    let heard = async {
        let told = "notification roots/list_changed";
        while !fast.log.lines().iter().any(|l| l == told) {
            assert!(started.elapsed() < Duration::from_secs(30), "not told");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        started.elapsed()
    };
    let added = [std::env::temp_dir().join("lib")];
    let ((), heard) = tokio::join!(manager.set_added_dirs(&added), heard);
    // Less than the limit of one notice: the fast server did not wait for the slow one.
    assert!(heard < Duration::from_secs(4), "{heard:?}");
    let took = started.elapsed();
    assert!(took >= Duration::from_secs(4), "not slow: {took:?}");
    assert!(took < Duration::from_secs(30), "{took:?}");
    manager.shutdown().await;
}
