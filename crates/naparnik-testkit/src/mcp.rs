//! Scripted MCP servers for the MCP client tests: [`ScriptedMcpServer`] (the tools), served over
//! stdio by the `mcp-test-server` binary of this crate, or in-process over streamable HTTP by
//! [`McpHttpServer`].
//!
//! Tools: `echo {text}`, `fail` (`isError`), `slow {seconds}` (sleeps; logs `cancelled slow` when
//! the client cancels), `crash` (exits the process), `image` (text, image, text), `env {name}`
//! (the value of a variable of the server's environment, or `<unset>`), `pid` (the server's
//! process id), `sleeper` (Unix: starts `sleep 300` as a child and returns its pid), `big {chars}`,
//! `described` (a 1500-character description and a fixed schema), `roots` (the roots capability
//! the client declared and, with it, the URIs of `roots/list`, one per line).
//!
//! With [`McpScript::offers`] it also has resources and prompts ([`offers`]).
//!
//! [`McpScript`] changes the tool list (more tools, a huge schema, names that collide after
//! sanitizing) or makes `tools/list` fail; the stdio server reads it from its environment.
//!
//! What happened is written to a log, one line per event: `start` (the stdio server process
//! started), `call <tool>`, `cancelled <tool>`, `list resources`, `list prompts`, `read <address>`,
//! `prompt <name>`, `notification cancelled`,
//! `notification roots/list_changed`, and for HTTP `header authorization: <value>`. The stdio
//! server appends to the file named by [`LOG_ENV`]; the HTTP server keeps the lines in memory.

pub mod offers;

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, CancelledNotificationParam,
    ContentBlock, GetPromptRequestParams, GetPromptResponse, ListPromptsResult,
    ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    ReadResourceRequestParams, ReadResourceResponse, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{NotificationContext, Peer, RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler};
use serde_json::{Value, json};

/// The stdio server appends its log lines to this file.
pub const LOG_ENV: &str = "NAPARNIK_MCP_TEST_LOG";

/// `tools/list` fails with this JSON-RPC error message, with `<ESC>` and `<BEL>` replaced by
/// those characters (the client masks the value it gave the child, so it must not appear as is).
pub const LIST_ERROR_ENV: &str = "NAPARNIK_MCP_TEST_LIST_ERROR";
/// This many more tools `extra_<n>`.
pub const EXTRA_TOOLS_ENV: &str = "NAPARNIK_MCP_TEST_EXTRA_TOOLS";
/// One more tool `huge` whose schema JSON has at least this many characters.
pub const SCHEMA_CHARS_ENV: &str = "NAPARNIK_MCP_TEST_SCHEMA_CHARS";
/// Any value: three more tools `a.b`, `a/b` and `a_b` (one name after sanitizing).
pub const DUPLICATES_ENV: &str = "NAPARNIK_MCP_TEST_DUPLICATES";
/// Resources and prompts ([`offers`]) with this many extra ones of each.
pub const OFFERS_ENV: &str = "NAPARNIK_MCP_TEST_OFFERS";

/// Changes of the scripted server's behaviour (see the module docs).
#[derive(Debug, Clone, Default)]
pub struct McpScript {
    pub list_error: Option<String>,
    pub extra_tools: usize,
    pub schema_chars: Option<usize>,
    pub duplicates: bool,
    /// Instead of [`ScriptedMcpServer::tool_list`].
    pub tools: Option<Vec<Tool>>,
    /// The server has resources and prompts ([`offers`]), so many extra ones of each.
    pub offers: Option<usize>,
}

impl McpScript {
    /// From the variables [`LIST_ERROR_ENV`], [`EXTRA_TOOLS_ENV`], [`SCHEMA_CHARS_ENV`],
    /// [`DUPLICATES_ENV`] and [`OFFERS_ENV`] of this process.
    pub fn from_env() -> Self {
        let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
        Self {
            list_error: std::env::var(LIST_ERROR_ENV)
                .ok()
                .map(|v| v.replace("<ESC>", "\x1b").replace("<BEL>", "\x07")),
            extra_tools: number(EXTRA_TOOLS_ENV).unwrap_or(0),
            schema_chars: number(SCHEMA_CHARS_ENV),
            duplicates: std::env::var_os(DUPLICATES_ENV).is_some(),
            tools: None,
            offers: number(OFFERS_ENV),
        }
    }
}

/// Where log lines go.
#[derive(Debug, Clone)]
pub enum McpLog {
    Memory(Arc<Mutex<Vec<String>>>),
    File(PathBuf),
    None,
}

impl McpLog {
    /// Appends one line.
    pub fn push(&self, line: &str) {
        match self {
            Self::Memory(lines) => lines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.to_owned()),
            Self::File(path) => {
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                {
                    let _ = writeln!(file, "{line}");
                }
            }
            Self::None => {}
        }
    }

    /// The lines so far.
    pub fn lines(&self) -> Vec<String> {
        match self {
            Self::Memory(lines) => lines.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            Self::File(path) => std::fs::read_to_string(path)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect(),
            Self::None => Vec::new(),
        }
    }
}

/// The scripted tools (see the module docs).
#[derive(Debug, Clone)]
pub struct ScriptedMcpServer {
    log: McpLog,
    script: McpScript,
}

impl ScriptedMcpServer {
    pub fn new(log: McpLog) -> Self {
        Self::with_script(log, McpScript::default())
    }

    pub fn with_script(log: McpLog, script: McpScript) -> Self {
        Self { log, script }
    }

    /// The number of extra resources and prompts; an error without the capability.
    fn extra_offers(&self) -> Result<usize, ErrorData> {
        let refused = || ErrorData::invalid_request("not offered", None);
        self.script.offers.ok_or_else(refused)
    }

    /// [`Self::tool_list`] with the changes of the script.
    pub fn tools(&self) -> Vec<Tool> {
        let mut tools = self.script.tools.clone().unwrap_or_else(Self::tool_list);
        let empty = || Arc::new(serde_json::Map::new());
        for n in 0..self.script.extra_tools {
            tools.push(Tool::new(format!("extra_{n}"), "Extra tool", empty()));
        }
        if let Some(chars) = self.script.schema_chars {
            let mut schema = serde_json::Map::new();
            schema.insert("type".to_owned(), json!("object"));
            schema.insert("description".to_owned(), json!("s".repeat(chars)));
            tools.push(Tool::new("huge", "Huge schema", Arc::new(schema)));
        }
        if self.script.duplicates {
            for name in ["a.b", "a/b", "a_b"] {
                tools.push(Tool::new(name, "Same name after sanitizing", empty()));
            }
        }
        tools
    }

    /// The tool list the server offers.
    pub fn tool_list() -> Vec<Tool> {
        let schema = |value: Value| match value {
            Value::Object(map) => Arc::new(map),
            _ => Arc::new(serde_json::Map::new()),
        };
        let string_arg = |name: &str| {
            schema(json!({
                "type": "object",
                "properties": { name: { "type": "string" } },
                "required": [name]
            }))
        };
        let number_arg = |name: &str| {
            schema(json!({
                "type": "object",
                "properties": { name: { "type": "number" } }
            }))
        };
        let no_args = || schema(json!({ "type": "object", "properties": {} }));
        vec![
            Tool::new("echo", "Returns the text", string_arg("text")),
            Tool::new("fail", "Always fails", no_args()),
            Tool::new("slow", "Sleeps", number_arg("seconds")),
            Tool::new("crash", "Exits the server process", no_args()),
            Tool::new("image", "Text and an image", no_args()),
            Tool::new(
                "env",
                "A variable of the server environment",
                string_arg("name"),
            ),
            Tool::new("pid", "Server process id", no_args()),
            Tool::new("sleeper", "Starts a child process", no_args()),
            Tool::new("big", "Many characters", number_arg("chars")),
            Tool::new("described", described_description(), described_schema()),
            Tool::new("roots", "The roots of the client", no_args()),
        ]
    }
}

/// The 1500-character description of `described`.
pub fn described_description() -> String {
    let mut text = "Описание инструмента. ".repeat(80);
    text.truncate(text.char_indices().nth(1500).map_or(text.len(), |(i, _)| i));
    text
}

/// The schema of `described`.
pub fn described_schema() -> Arc<serde_json::Map<String, Value>> {
    match json!({
        "type": "object",
        "properties": {
            "query": { "type": "string", "description": "что искать" },
            "limit": { "type": "integer", "minimum": 1 }
        },
        "required": ["query"],
        "additionalProperties": false
    }) {
        Value::Object(map) => Arc::new(map),
        _ => Arc::new(serde_json::Map::new()),
    }
}

fn text_result(text: impl Into<String>) -> CallToolResponse {
    CallToolResult::success(vec![ContentBlock::text(text.into())]).into()
}

impl ServerHandler for ScriptedMcpServer {
    fn get_info(&self) -> ServerConfig {
        let tools = ServerCapabilities::builder().enable_tools();
        ServerConfig::new(match self.script.offers {
            Some(_) => tools.enable_resources().enable_prompts().build(),
            None => tools.build(),
        })
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        self.log.push("list resources");
        Ok(offers::list_resources(self.extra_offers()?, request))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        self.extra_offers()?;
        Ok(offers::list_templates())
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.log.push(&format!("read {}", request.uri));
        offers::read(&request.uri).map(Into::into)
    }

    async fn list_prompts(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        self.log.push("list prompts");
        Ok(offers::list_prompts(self.extra_offers()?, request))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        self.log.push(&format!("prompt {}", request.name));
        offers::prompt(&request).map(Into::into)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        if let Some(message) = &self.script.list_error {
            return Err(ErrorData::internal_error(message.clone(), None));
        }
        Ok(ListToolsResult::with_all_items(self.tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.to_string();
        self.log.push(&format!("call {name}"));
        let args = request.arguments.unwrap_or_default();
        let str_arg = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
        let num_arg = |key: &str| args.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        Ok(match name.as_str() {
            "echo" => text_result(str_arg("text")),
            "fail" => CallToolResult::error(vec![ContentBlock::text("tool failed")]).into(),
            "slow" => {
                let wait = Duration::from_secs_f64(num_arg("seconds").max(0.0));
                tokio::select! {
                    () = tokio::time::sleep(wait) => text_result("slept"),
                    () = context.ct.cancelled() => {
                        self.log.push("cancelled slow");
                        text_result("cancelled")
                    }
                }
            }
            "crash" => std::process::exit(3),
            "image" => CallToolResult::success(vec![
                ContentBlock::text("before"),
                ContentBlock::image("iVBORw0KGgo=", "image/png"),
                ContentBlock::text("after"),
            ])
            .into(),
            "env" => {
                text_result(std::env::var(str_arg("name")).unwrap_or_else(|_| "<unset>".to_owned()))
            }
            "pid" => text_result(std::process::id().to_string()),
            "sleeper" => match std::process::Command::new("sleep").arg("300").spawn() {
                Ok(child) => text_result(child.id().to_string()),
                Err(e) => CallToolResult::error(vec![ContentBlock::text(e.to_string())]).into(),
            },
            "big" => text_result("x".repeat(num_arg("chars").max(0.0) as usize)),
            "described" => text_result("ok"),
            "roots" => text_result(client_roots(&context.peer).await),
            other => {
                CallToolResult::error(vec![ContentBlock::text(format!("no tool {other}"))]).into()
            }
        })
    }

    async fn on_cancelled(
        &self,
        _notification: CancelledNotificationParam,
        _context: NotificationContext<RoleServer>,
    ) {
        self.log.push("notification cancelled");
    }

    async fn on_roots_list_changed(&self, _context: NotificationContext<RoleServer>) {
        self.log.push("notification roots/list_changed");
    }
}

/// What the tool `roots` answers: `capability: none`, or `capability: listChanged=<bool>` and the
/// URIs the client gives.
#[allow(deprecated)] // roots: deprecated by SEP-2577, still what the client implements
async fn client_roots(peer: &Peer<RoleServer>) -> String {
    let declared = peer
        .peer_info()
        .and_then(|info| info.capabilities.roots.clone());
    let Some(declared) = declared else {
        return "capability: none".to_owned();
    };
    let changed = declared.list_changed.unwrap_or(false);
    let mut lines = vec![format!("capability: listChanged={changed}")];
    match peer.list_roots().await {
        Ok(result) => lines.extend(result.roots.into_iter().map(|root| root.uri)),
        Err(error) => lines.push(error.to_string()),
    }
    lines.join("\n")
}

/// [`ScriptedMcpServer`] over streamable HTTP on `127.0.0.1`, on the current tokio runtime.
/// Stops when dropped.
pub struct McpHttpServer {
    /// `http://127.0.0.1:<port>/mcp`.
    pub url: String,
    pub log: McpLog,
    task: tokio::task::JoinHandle<()>,
}

impl McpHttpServer {
    pub async fn start() -> std::io::Result<Self> {
        Self::scripted(McpScript::default()).await
    }

    pub async fn scripted(script: McpScript) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let log = McpLog::Memory(Arc::default());
        let server_log = log.clone();
        let service: StreamableHttpService<ScriptedMcpServer, LocalSessionManager> =
            StreamableHttpService::new(
                move || {
                    let (log, script) = (server_log.clone(), script.clone());
                    Ok(ScriptedMcpServer::with_script(log, script))
                },
                Arc::new(LocalSessionManager::default()),
                StreamableHttpServerConfig::default(),
            );
        let header_log = log.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let service = service.clone();
                let header_log = header_log.clone();
                tokio::spawn(async move {
                    let hyper_service = hyper::service::service_fn(
                        move |request: hyper::Request<hyper::body::Incoming>| {
                            if let Some(value) = request.headers().get("authorization") {
                                header_log.push(&format!(
                                    "header authorization: {}",
                                    String::from_utf8_lossy(value.as_bytes())
                                ));
                            }
                            let inner = TowerToHyperService::new(service.clone());
                            async move { hyper::service::Service::call(&inner, request).await }
                        },
                    );
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), hyper_service)
                        .await;
                });
            }
        });
        Ok(Self { url, log, task })
    }
}

impl Drop for McpHttpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}
