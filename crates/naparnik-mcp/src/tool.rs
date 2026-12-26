//! An MCP tool as a client tool: `mcp__<server>__<tool>`.

use std::sync::Arc;

use async_trait::async_trait;
use naparnik_core::config::McpTransport;
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::tool::{Tool, ToolContext, ToolOutput, ToolSpec, truncate_middle};
use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::ServiceError;
use rmcp::transport::streamable_http_client::StreamableHttpError;
use serde_json::Value;
use tokio::time::{Instant, sleep_until, timeout_at};

use crate::server::Server;
use crate::{model_text, text};

/// Longest description given to the model, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 1000;
/// Longest approval summary of a call, in characters.
const MAX_SUMMARY_CHARS: usize = 200;
/// Longest error of a call: more than of other requests, it may list what is wrong with the arguments.
const MAX_ERROR_CHARS: usize = 4000;

/// Prefix of every MCP client tool name.
pub const TOOL_PREFIX: &str = naparnik_core::tool::MCP_TOOL_PREFIX;

/// `mcp__<server>__<tool>`, with characters the API does not accept in a name (anything but
/// latin letters, digits, `_` and `-`) replaced by `_`.
pub fn tool_name(server: &str, tool: &str) -> String {
    let tool: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{TOOL_PREFIX}{server}__{tool}")
}

/// `description` cut to [`MAX_DESCRIPTION_CHARS`] characters (the last one `…` when cut).
pub fn cut_description(description: &str) -> String {
    if description.chars().count() <= MAX_DESCRIPTION_CHARS {
        return description.to_owned();
    }
    let mut cut: String = description
        .chars()
        .take(MAX_DESCRIPTION_CHARS - 1)
        .collect();
    cut.push('…');
    cut
}

/// Characters of a tool's schema JSON (a tool above [`crate::MAX_SCHEMA_CHARS`] is dropped).
pub fn schema_chars(spec: &ToolSpec) -> usize {
    spec.parameters.to_string().chars().count()
}

/// The schema of `tool` is within [`crate::MAX_SCHEMA_CHARS`].
pub(crate) fn has_usable_schema(tool: &rmcp::model::Tool) -> bool {
    let schema = serde_json::to_string(tool.input_schema.as_ref()).unwrap_or_default();
    schema.chars().count() <= crate::MAX_SCHEMA_CHARS
}

/// Characters of a tool definition as sent to the API: name, description and the schema's JSON.
pub fn definition_chars(spec: &ToolSpec) -> usize {
    spec.name.chars().count()
        + spec.description.chars().count()
        + spec.parameters.to_string().chars().count()
}

/// One tool of one server.
pub struct McpTool {
    server: Arc<Server>,
    /// The server's own name of the tool.
    remote: String,
    spec: ToolSpec,
}

impl McpTool {
    pub(crate) fn new(server: Arc<Server>, tool: &rmcp::model::Tool) -> Self {
        let description = tool
            .description
            .as_deref()
            .or(tool.title.as_deref())
            .unwrap_or_default();
        let spec = ToolSpec {
            name: tool_name(server.name(), &tool.name),
            description: cut_description(description),
            parameters: Value::Object(tool.input_schema.as_ref().clone()),
        };
        Self {
            server,
            remote: tool.name.to_string(),
            spec,
        }
    }

    /// The server this tool belongs to.
    pub fn server_name(&self) -> &str {
        self.server.name()
    }

    /// The tool's name on its server.
    pub fn remote_name(&self) -> &str {
        &self.remote
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let arguments = match args {
            Value::Object(map) => Some(map),
            Value::Null => None,
            _ => return ToolOutput::error(model_text::ARGS_NOT_OBJECT),
        };
        let mut params = CallToolRequestParams::new(self.remote.clone());
        if let Some(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        // A restart has its own timeout. Once connected, both attempts share one deadline.
        let mut deadline = None;
        for _ in 0..2 {
            let (peer, connection) = match self.server.peer().await {
                Ok(peer) => peer,
                Err((model, screen)) => return ToolOutput::error(model).with_display(screen),
            };
            let over = *deadline.get_or_insert_with(|| self.server.call_deadline());
            // Check the deadline before polling a retry: reconnecting may have used up the time.
            // Dropping a pending request makes rmcp send notifications/cancelled.
            let result = tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => return ToolOutput::error(model_text::CALL_CANCELLED),
                () = sleep_until(over) => return self.timed_out(connection, ctx).await,
                result = peer.call_tool(params.clone()) => result,
            };
            let error = match result {
                Ok(result) => return to_output(&result, ctx.limits.max_output_chars),
                Err(error) => error,
            };
            if let Some(output) = self.call_error(&error, connection, over).await {
                return output;
            }
        }
        let (model, screen) = self.server.down_texts();
        ToolOutput::error(model).with_display(screen)
    }

    async fn timed_out(&self, connection: usize, ctx: &ToolContext) -> ToolOutput {
        let lost = tokio::select! {
            biased;
            () = ctx.cancel.cancelled() => return ToolOutput::error(model_text::CALL_CANCELLED),
            lost = self.server.check_after_timeout(connection) => lost,
        };
        if let Some((model, screen)) = lost {
            return ToolOutput::timeout(model).with_display(screen);
        }
        ToolOutput::timeout(model_text::call_timeout(
            self.server.name(),
            self.server.config.tool_timeout.as_secs(),
        ))
    }

    /// Only a refusal allows another attempt with a new sign-in. If discovery takes too long,
    /// report the error the server already returned.
    async fn call_error(
        &self,
        error: &ServiceError,
        connection: usize,
        over: Instant,
    ) -> Option<ToolOutput> {
        if let ServiceError::McpError(reply) = error {
            if matches!(self.server.config.transport, McpTransport::Http { .. })
                && interrupted_stream(reply)
            {
                return Some(self.lost_reply(error));
            }
            // The server replied before the connection changed. Its answer still stands.
            return Some(self.failed(error));
        }
        match timeout_at(over, self.server.lost_sign_in(error, connection)).await {
            Ok(true) => return None,
            Err(_) => return Some(self.failed(error)),
            Ok(false) => {}
        }
        if let Some((model, screen)) = self.server.why_not_renewed(error) {
            return Some(ToolOutput::error(model).with_display(screen));
        }
        if let Some(output) = self.http_failure(error) {
            return Some(output);
        }
        if let Some((model, screen)) = self.server.why_lost().await {
            return Some(ToolOutput::error(model).with_display(screen));
        }
        // An HTTP POST can fail on its own. A stdio connection may already have been replaced.
        Some(match error {
            ServiceError::TransportClosed | ServiceError::TransportSend(_) => {
                self.lost_reply(error)
            }
            _ => self.failed(error),
        })
    }

    fn lost_reply(&self, error: &ServiceError) -> ToolOutput {
        let (model, screen) = self.server.lost_reply();
        let why = self.server.said_within(error, MAX_ERROR_CHARS);
        ToolOutput::error(format!("{model} ({why})")).with_display(format!("{screen} ({why})"))
    }

    /// A POST can be refused or fail before it goes out. A gateway error still leaves
    /// open whether the server acted on the request.
    fn http_failure(&self, error: &ServiceError) -> Option<ToolOutput> {
        use StreamableHttpError as Http;

        if error.is_authorization_required() {
            return Some(self.failed(error));
        }
        match http_cause(error)? {
            Http::Auth(_) | Http::AuthRequired(_) | Http::SessionExpired => {
                Some(self.failed(error))
            }
            Http::InsufficientScope(_) => Some(self.failed(&format_args!("HTTP 403 ({error})"))),
            Http::Client(e) if e.is_connect() => Some(self.failed(error)),
            Http::UnexpectedServerResponse(s) if s.starts_with("HTTP 4") => {
                Some(self.failed(error))
            }
            Http::HttpStatus(e) if (400..500).contains(&e.status) => Some(self.failed(error)),
            Http::HttpStatus(e) if (500..600).contains(&e.status) => {
                let name = self.server.name();
                Some(
                    ToolOutput::error(model_text::server_error(name, e.status))
                        .with_display(text::server_error(name, e.status)),
                )
            }
            _ => None,
        }
    }

    fn failed(&self, error: &impl std::fmt::Display) -> ToolOutput {
        ToolOutput::error(format!(
            "{} {}: {}: {}",
            model_text::SERVER,
            self.server.name(),
            model_text::CALL_FAILED,
            self.server.said_within(error, MAX_ERROR_CHARS)
        ))
    }
}

/// rmcp 3.16.0 synthesizes these internal errors when an HTTP reply stream loses
/// its session. The original POST may already have taken effect.
fn interrupted_stream(reply: &rmcp::ErrorData) -> bool {
    reply.code == rmcp::model::ErrorCode::INTERNAL_ERROR
        && reply.data.is_none()
        && matches!(
            reply.message.as_ref(),
            "Session expired (HTTP 404)"
                | "streamable HTTP session was re-initialized before the response arrived"
        )
}

fn http_cause(error: &ServiceError) -> Option<&StreamableHttpError<reqwest::Error>> {
    let ServiceError::TransportSend(sent) = error else {
        return None;
    };
    let cause: &(dyn std::error::Error + 'static) = sent.error.as_ref();
    std::iter::successors(Some(cause), |e| e.source()).find_map(|e| e.downcast_ref())
}

#[async_trait]
impl Tool for McpTool {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    /// Not while the server waits for a sign-in.
    fn offered(&self) -> bool {
        !self.server.wants_sign_in()
    }

    /// Every MCP tool may change anything (`readOnlyHint` is not trusted): `Network` asks in
    /// `ask` and `auto-edit`, is denied in `plan` and allowed in `full-auto` by the mode table,
    /// without the shell-syntax checks of `Execute`.
    fn risk(&self, _args: &Value, _ctx: &ToolContext) -> Risk {
        Risk::Network
    }

    /// The arguments as compact JSON, cut to 200 characters.
    fn summary(&self, args: &Value, _ctx: &ToolContext) -> String {
        let json = match args {
            Value::Null => String::new(),
            Value::Object(map) if map.is_empty() => String::new(),
            other => other.to_string(),
        };
        if json.chars().count() <= MAX_SUMMARY_CHARS {
            return json;
        }
        let mut cut: String = json.chars().take(MAX_SUMMARY_CHARS - 1).collect();
        cut.push('…');
        cut
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let mut output = self.call(args, ctx).await;
        if let Some(notice) = self.server.sandbox_notice() {
            let message = notice.screen;
            ctx.emit(Event::Warning { message });
            output.text.push('\n');
            output.text.push_str(&notice.model);
        }
        output
    }
}

/// Text blocks joined by newlines; other blocks become a one-line note; `isError` -> `Error`.
fn to_output(result: &CallToolResult, max_chars: usize) -> ToolOutput {
    let mut parts: Vec<String> = Vec::with_capacity(result.content.len());
    for block in &result.content {
        match block {
            ContentBlock::Text(text) => parts.push(text.text.clone()),
            ContentBlock::Image(image) => {
                parts.push(format!("{} {}]", model_text::NON_TEXT, image.mime_type));
            }
            ContentBlock::Audio(audio) => {
                parts.push(format!("{} {}]", model_text::NON_TEXT, audio.mime_type));
            }
            ContentBlock::Resource(_) => parts.push(format!("{} resource]", model_text::NON_TEXT)),
            ContentBlock::ResourceLink(link) => {
                parts.push(format!(
                    "{} resource_link {}]",
                    model_text::NON_TEXT,
                    link.uri
                ));
            }
            _ => parts.push(format!("{} ?]", model_text::NON_TEXT)),
        }
    }
    let mut joined = parts.join("\n");
    if joined.is_empty()
        && let Some(structured) = &result.structured_content
    {
        joined = structured.to_string();
    }
    if joined.is_empty() {
        joined = model_text::NO_CONTENT.to_owned();
    }
    let joined = truncate_middle(&joined, max_chars);
    if result.is_error == Some(true) {
        ToolOutput::error(joined)
    } else {
        ToolOutput::ok(joined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn check_unsent_calls(tool: &McpTool, connection: usize) {
        use rmcp::transport::DynamicTransportError;
        use rmcp::transport::auth::AuthError;

        // Reserve a port without listening on it.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = socket.local_addr().unwrap();
        let refused = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://{addr}/mcp"))
            .send()
            .await
            .unwrap_err();
        assert!(refused.is_connect());
        for cause in [
            StreamableHttpError::Client(refused),
            StreamableHttpError::Auth(AuthError::InternalError("token unavailable".into())),
            StreamableHttpError::SessionExpired,
        ] {
            let why = cause.to_string();
            let error = ServiceError::TransportSend(DynamicTransportError::from_parts(
                "http",
                std::any::TypeId::of::<()>(),
                Box::new(cause),
            ));
            let out = tool
                .call_error(&error, connection, tool.server.call_deadline())
                .await
                .unwrap();
            assert!(out.text.contains("call failed"), "{}", out.text);
            assert!(out.text.contains(&why), "{}", out.text);
            assert!(!out.text.contains("unknown"), "{}", out.text);
        }
    }

    async fn check_interrupted_streams(tool: &McpTool, connection: usize) {
        use rmcp::ErrorData;

        for message in [
            "Session expired (HTTP 404)",
            "streamable HTTP session was re-initialized before the response arrived",
        ] {
            let error = ServiceError::McpError(ErrorData::internal_error(message, None));
            let out = tool
                .call_error(&error, connection, tool.server.call_deadline())
                .await
                .unwrap();
            assert!(out.text.contains(message), "{}", out.text);
            assert!(out.text.contains("unknown"), "{}", out.text);
            assert!(out.display.unwrap().contains("неизвестно"));

            for reply in [
                ErrorData::invalid_params(message, None),
                ErrorData::internal_error(message, Some(serde_json::json!({}))),
                ErrorData::internal_error(format!("{message} on the server"), None),
            ] {
                let out = tool
                    .call_error(
                        &ServiceError::McpError(reply),
                        connection,
                        tool.server.call_deadline(),
                    )
                    .await
                    .unwrap();
                assert!(out.text.contains("call failed"), "{}", out.text);
                assert!(!out.text.contains("unknown"), "{}", out.text);
            }
        }
    }

    /// Delay handling the two errors until the connection that carried the calls is gone.
    #[tokio::test]
    async fn a_late_error_distinguishes_a_reply_from_a_lost_connection() {
        use std::collections::HashMap;
        use std::time::Duration;

        use naparnik_core::config::{McpServerConfig, McpServerName, McpSource, McpTransport};
        use naparnik_core::sandbox::CommandSandbox;
        use naparnik_testkit::mcp::McpHttpServer;

        let site = McpHttpServer::start().await.unwrap();
        let config = McpServerConfig {
            name: McpServerName::try_from("demo".to_owned()).unwrap(),
            source: McpSource::User,
            transport: McpTransport::Http {
                url: site.url.clone(),
                headers: Default::default(),
                oauth_client_id: None,
            },
            enabled: true,
            startup_timeout: Duration::from_secs(10),
            tool_timeout: Duration::from_secs(10),
            tools_allow: None,
            tools_deny: Vec::new(),
        };
        let options = crate::McpStartOptions {
            project_root: std::env::temp_dir(),
            project_trusted: false,
            trust_changed: false,
            env: Arc::new(HashMap::<String, String>::new()),
            trusted_files: Default::default(),
            sandbox: Arc::new(CommandSandbox::off()),
            hidden_env: Vec::new(),
            proxy: Arc::default(),
            renewals: Default::default(),
        };
        let servers = [(config.name.clone(), config)].into_iter().collect();
        let manager = crate::McpManager::start(&servers, options).await;
        let server = &manager.servers[0];
        let remote = rmcp::model::Tool::new("echo", "Echo", Arc::new(serde_json::Map::new()));
        let tool = McpTool::new(Arc::clone(server), &remote);
        let (_, old) = server.peer().await.unwrap();
        check_unsent_calls(&tool, old).await;
        check_interrupted_streams(&tool, old).await;
        let reply = ServiceError::McpError(rmcp::ErrorData::invalid_params("missing text", None));
        server.signed_out().await;
        let out = tool
            .call_error(&reply, old, server.call_deadline())
            .await
            .unwrap();
        assert!(out.text.contains("missing text"), "{}", out.text);
        assert!(!out.text.contains("unknown"), "{}", out.text);

        server.reconnect().await.unwrap();
        let (_, new) = server.peer().await.unwrap();
        assert_ne!(new, old);
        let closed = ServiceError::TransportClosed;
        let out = tool
            .call_error(&closed, old, server.call_deadline())
            .await
            .unwrap();
        assert!(out.text.contains("unknown"), "{}", out.text);
        assert!(out.text.contains(&closed.to_string()), "{}", out.text);
        assert!(out.display.unwrap().contains("неизвестно"));
        assert_eq!(server.peer().await.unwrap().1, new);
        manager.shutdown().await;
    }

    #[test]
    fn names_and_descriptions() {
        assert_eq!(tool_name("its", "search"), "mcp__its__search");
        assert_eq!(tool_name("a-b", "files/read.v2"), "mcp__a-b__files_read_v2");
        assert_eq!(tool_name("s", "поиск"), "mcp__s_______");
        let long = "д".repeat(1500);
        let cut = cut_description(&long);
        assert_eq!(cut.chars().count(), MAX_DESCRIPTION_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(cut_description("short"), "short");
    }

    #[test]
    fn results_are_joined_noted_and_limited() {
        let result = CallToolResult::success(vec![
            ContentBlock::text("one"),
            ContentBlock::image("AAAA", "image/png"),
            ContentBlock::text("two"),
        ]);
        let out = to_output(&result, 1000);
        assert_eq!(out.status, naparnik_core::tool::ToolOutcome::Ok);
        assert_eq!(
            out.text,
            format!("one\n{} image/png]\ntwo", model_text::NON_TEXT)
        );

        let error = CallToolResult::error(vec![ContentBlock::text("bad")]);
        let out = to_output(&error, 1000);
        assert_eq!(out.status, naparnik_core::tool::ToolOutcome::Error);
        assert_eq!(out.text, "bad");

        let big = CallToolResult::success(vec![ContentBlock::text("x".repeat(5000))]);
        let out = to_output(&big, 300);
        assert!(out.text.chars().count() < 400, "{}", out.text.len());
    }
}
