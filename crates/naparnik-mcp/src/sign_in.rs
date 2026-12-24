//! Signing in to a server and out of it, as the user asks for it by the server's name.

use std::sync::Arc;

use naparnik_core::config::McpTransport;
use naparnik_core::tool::Tool;

use crate::oauth::{self, Address, Records};
use crate::server::Server;
use crate::{McpManager, McpTool, offer, start_failed, text};

/// What a sign-in gave.
pub struct SignedIn {
    /// All tools of the server, for the running session.
    pub tools: Vec<Arc<dyn Tool>>,
    /// What went wrong after the sign-in itself: the connection, tools left out.
    pub warnings: Vec<String>,
}

/// What a sign-in to a server needs.
struct Target<'a> {
    address: Address,
    records: &'a Records,
    client_id: Option<&'a str>,
}

fn target(server: &Server) -> Result<Target<'_>, String> {
    if server.held_back() {
        let state = server.state().describe();
        return Err(format!("{}: {state}", text::SIGN_IN_NOT_ALLOWED));
    }
    let McpTransport::Http {
        url,
        oauth_client_id,
        ..
    } = &server.config.transport
    else {
        return Err(text::SIGN_IN_ONLY_HTTP.to_owned());
    };
    Ok(Target {
        address: Address::of(url)?,
        records: server.records().ok_or(text::SIGN_IN_NOWHERE)?,
        client_id: oauth_client_id.as_deref(),
    })
}

impl McpManager {
    fn named(&self, name: &str) -> Result<&Arc<Server>, String> {
        let server = self.servers.iter().find(|server| server.name() == name);
        server.ok_or_else(|| text::NO_SUCH_SERVER.to_owned())
    }

    /// Signs the user in to the server `name` and connects it. `opened` gets the address to open in the
    /// browser; then this waits for the browser. Dropping the future gives the sign-in up; what was
    /// stored before stays. The error is a text for the user without the name of the server.
    pub async fn sign_in(
        &self,
        name: &str,
        opened: impl FnOnce(&str) + Send,
    ) -> Result<SignedIn, String> {
        let server = self.named(name)?;
        let target = target(server)?;
        if server.has_own_key() {
            return Err(text::SIGN_IN_OWN_KEY.to_owned());
        }
        oauth::sign_in(&target.address, target.client_id, target.records, opened).await?;
        let mut warnings = Vec::new();
        match server.reconnect().await {
            Ok(remote) => {
                let mut tools = self.offered();
                tools.retain(|tool| tool.server_name() != name);
                offer(server, &remote, &mut tools, &mut warnings);
            }
            Err(error) => warnings.push(start_failed(server, &error)),
        }
        let own = |tool: &&Arc<McpTool>| tool.server_name() == name;
        let tools = self.offered();
        let tools = tools.iter().filter(own);
        Ok(SignedIn {
            tools: tools.map(|t| Arc::clone(t) as Arc<dyn Tool>).collect(),
            warnings,
        })
    }

    /// Forgets the sign-in to the server `name` and disconnects the servers at its address;
    /// `false`: there was none. The authorization server is not told: `rmcp` has no revocation.
    pub async fn sign_out(&self, name: &str) -> Result<bool, String> {
        let target = target(self.named(name)?)?;
        if !target.records.remove(&target.address).await? {
            return Ok(false);
        }
        for server in &self.servers {
            let same = |url: &str| Address::of(url).as_ref() == Ok(&target.address);
            if let McpTransport::Http { url, .. } = &server.config.transport
                && same(url)
                && !server.held_back()
                && !server.has_own_key()
            {
                server.signed_out().await;
            }
        }
        Ok(true)
    }
}
