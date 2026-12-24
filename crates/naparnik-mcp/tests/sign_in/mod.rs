//! What the tests of the sign-in share: a server `demo` as a session starts it, and the user who signs
//! in to it.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::config::{FilePins, McpServerConfig, McpServerName, McpSource, McpTransport};
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::tool::{Tool, ToolContext, ToolOutput};
use naparnik_mcp::{McpManager, McpStartOptions, Renewals, SignInError, SignedIn};
use naparnik_testkit::oauth::browse;
use serde_json::json;

const LIMIT: Duration = Duration::from_secs(60);

pub fn server(name: &str, url: &str, client_id: Option<&str>) -> McpServerConfig {
    McpServerConfig {
        name: McpServerName::try_from(name.to_owned()).unwrap(),
        source: McpSource::User,
        transport: McpTransport::Http {
            url: url.to_owned(),
            headers: BTreeMap::new(),
            oauth_client_id: client_id.map(str::to_owned),
        },
        enabled: true,
        startup_timeout: Duration::from_secs(30),
        tool_timeout: Duration::from_secs(60),
        tools_allow: None,
        tools_deny: Vec::new(),
    }
}

/// The servers before their start, with the sign-ins of `dir`.
pub fn prepare_all(configs: Vec<McpServerConfig>, dir: &Path) -> McpManager {
    let servers = configs.into_iter().map(|c| (c.name.clone(), c)).collect();
    let options = McpStartOptions {
        project_root: std::env::temp_dir(),
        project_trusted: false,
        trust_changed: false,
        env: Arc::new(HashMap::<String, String>::new()),
        trusted_files: FilePins::new(),
        sandbox: Arc::new(CommandSandbox::off()),
        hidden_env: Vec::new(),
        proxy: Arc::default(),
        renewals: Renewals::default(),
    };
    McpManager::prepare(&servers, options, Some(dir.join("mcp-auth")))
}

pub fn prepare(config: McpServerConfig, dir: &Path) -> McpManager {
    prepare_all(vec![config], dir)
}

/// The server as a session starts it.
pub async fn start(config: McpServerConfig, dir: &Path) -> McpManager {
    let mut manager = prepare(config, dir);
    manager.start_servers().await;
    manager
}

/// Signs in to `demo`; `browser` gets the address.
pub async fn sign_in_with<F>(
    manager: &McpManager,
    browser: impl Fn(String) -> F + Send,
) -> Result<SignedIn, SignInError>
where
    F: Future<Output = ()> + Send + 'static,
{
    let opened = move |address: &str| drop(tokio::spawn(browser(address.to_owned())));
    let end = manager.sign_in("demo", opened, std::future::pending());
    tokio::time::timeout(LIMIT, end).await.unwrap()
}

pub async fn sign_in(manager: &McpManager) -> Result<SignedIn, SignInError> {
    sign_in_with(manager, |address| async move {
        browse(&address).await.unwrap();
    })
    .await
}

pub async fn call(echo: &Arc<dyn Tool>) -> ToolOutput {
    let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
    echo.run(json!({"text": "привет"}), &ctx).await
}

/// `echo` as the model is offered it now. Kept, it is the tool of a call that has begun: it can be
/// called also when it is no longer offered.
pub fn echo_tool(manager: &McpManager) -> Arc<dyn Tool> {
    let mut tools = manager.tools().into_iter();
    tools.find(|t| t.spec().name == "mcp__demo__echo").unwrap()
}

pub async fn echo(manager: &McpManager) -> ToolOutput {
    call(&echo_tool(manager)).await
}
