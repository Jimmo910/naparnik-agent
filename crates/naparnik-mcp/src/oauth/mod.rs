//! The sign-in to an HTTP server through the browser (OAuth 2.1 with PKCE, the authorization part of
//! the MCP specification). `rmcp` has the protocol; here are the parts that touch the user's
//! computer: the way through the browser ([`attempt`]), where the sign-ins lie ([`store`]), which
//! addresses are talked to ([`requests`]) and the listener the browser comes back to ([`listener`]).
//!
//! Only the user starts a sign-in (`/mcp login`, `naparnik mcp login`): no tool does.

mod attempt;
mod client;
mod listener;
mod renewal;
mod requests;
mod store;

use std::error::Error as _;
use std::sync::Arc;

use naparnik_core::proxy::ProxyChoice;
use reqwest::Url;
use rmcp::transport::auth::{AuthError, OAuthClientConfig};
use rmcp::transport::{AuthorizationManager, WWWAuthenticateParams};

use crate::line::MAX_SAID_CHARS;
use crate::secrets::Secrets;
use crate::text;
pub(crate) use attempt::sign_in;
pub(crate) use client::SignedInClient;
pub use renewal::Renewals;
pub(crate) use renewal::{Failure, Renewal};
use requests::GuardedHttp;
pub(crate) use requests::mcp_client;
use store::RecordStore;
pub(crate) use store::Records;

/// The canonical address of a server: what a stored sign-in belongs to. The name of a server is the
/// choice of whoever wrote the settings, so it is never the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Address(Url);

impl Address {
    /// The address of `url`; the error says why nobody can sign in there.
    pub(crate) fn of(url: &str) -> Result<Self, String> {
        let mut url = Url::parse(url).map_err(|e| format!("{}: {e}", text::BAD_ADDRESS))?;
        url.set_fragment(None);
        if !allowed(&url, &url) {
            return Err(text::SIGN_IN_NEEDS_HTTPS.to_owned());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(text::SIGN_IN_WITH_PASSWORD.to_owned());
        }
        Ok(Self(url))
    }

    pub(crate) fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The server as the authorization server and the browser get it named: a query may have a key in
    /// it.
    fn resource(&self) -> Url {
        let mut url = self.0.clone();
        url.set_query(None);
        url
    }
}

fn is_loopback(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Whether `url` may take part in a sign-in to the server at `base`: `https`; `http` only when both
/// are on this computer.
fn allowed(url: &Url, base: &Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => is_loopback(url) && is_loopback(base),
        _ => false,
    }
}

/// `message` with what a server wrote in it: secrets masked, control characters escaped, long text cut.
fn server_text(message: &str, secrets: &Secrets) -> String {
    secrets.said(message, MAX_SAID_CHARS)
}

fn describe(error: &AuthError, secrets: &Secrets) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !message.contains(&cause_text) {
            message.push_str(": ");
            message.push_str(&cause_text);
        }
        source = cause.source();
    }
    server_text(&message, secrets)
}

fn failed(error: &AuthError, secrets: &Secrets) -> String {
    match error {
        AuthError::PkceUnsupported => text::NO_PKCE.to_owned(),
        _ => format!("{}: {}", text::SIGN_IN_FAILED, describe(error, secrets)),
    }
}

async fn manager(
    address: &Address,
    http: Arc<GuardedHttp>,
    secrets: &Secrets,
) -> Result<AuthorizationManager, String> {
    AuthorizationManager::new_with_oauth_http_client(address.resource(), http)
        .await
        .map_err(|e| failed(&e, secrets))
}

/// Whether the server at `address`, which has just refused a request with `challenge`, can be signed in
/// to: the challenge says how, or the server publishes it. The error says why that could not be found out.
pub(crate) async fn is_offered(
    address: &Address,
    challenge: Option<&str>,
    secrets: &Secrets,
    proxy: &Arc<ProxyChoice>,
) -> Result<bool, String> {
    let named = |challenge| WWWAuthenticateParams::parse(challenge, &address.0);
    if challenge.is_some_and(|challenge| named(challenge).resource_metadata_url.is_some()) {
        return Ok(true);
    }
    let http = GuardedHttp::new(&address.0, secrets.clone(), proxy)?;
    let manager = manager(address, Arc::new(http), secrets).await?;
    let found = manager.resolve_metadata().await;
    let found = found.map_err(|e| describe(&e, secrets))?;
    Ok(found.source.is_discovered())
}

/// The HTTP client for the server at `address` with its stored sign-in; `None` when there is none, or
/// it is not from the authorization server the address names now. `renewal` learns why the metadata did
/// not come, if this fails for that, and how the refreshes of the token end.
pub(crate) async fn signed_in(
    address: &Address,
    records: &Records,
    secrets: &Secrets,
    proxy: &Arc<ProxyChoice>,
    renewal: &Renewal,
) -> Result<Option<SignedInClient>, String> {
    renewal.forget();
    let Some(record) = records.load(address)? else {
        return Ok(None);
    };
    let http = GuardedHttp::new(&address.0, secrets.clone(), proxy)?;
    let http = Arc::new(http.noting(renewal));
    let store = RecordStore {
        records: records.clone(),
        address: address.clone(),
        secrets: secrets.clone(),
        client_refused: http.client_refused(),
    };
    let mut manager = manager(address, http, secrets).await?;
    manager.set_credential_store(store);
    let known = manager.initialize_from_store().await;
    if !known.map_err(|e| failed(&e, secrets))? {
        return Ok(None);
    }
    if let Some(secret) = record.registration.client_secret {
        let id = record.credentials.client_id;
        let config = OAuthClientConfig::new(id, address.resource()).with_client_secret(secret);
        let configured = manager.configure_client(config);
        configured.map_err(|e| failed(&e, secrets))?;
    }
    let client = mcp_client(proxy)?;
    let (records, address) = (records.clone(), address.clone());
    let client = SignedInClient::new(client, manager, records, address, renewal.clone());
    Ok(Some(client))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_canonical_and_not_a_name() {
        let same = |a: &str, b: &str| Address::of(a).unwrap() == Address::of(b).unwrap();
        assert!(same(
            "https://Example.com:443/mcp#x",
            "https://example.com/mcp"
        ));
        assert!(!same("https://example.com/mcp", "https://example.org/mcp"));
        assert!(!same("https://example.com/a", "https://example.com/b"));
        assert!(!same("http://127.0.0.1:1/mcp", "http://127.0.0.1:2/mcp"));
    }

    #[test]
    fn only_https_and_this_computer_take_part_in_a_sign_in() {
        for good in [
            "https://example.com/mcp",
            "http://127.0.0.1:1/",
            "http://localhost:1/",
            "http://[::1]:1/",
        ] {
            assert!(Address::of(good).is_ok(), "{good}");
        }
        for bad in [
            "http://example.com/mcp",
            "http://localhost.example.com/",
            "https://user:fake@example.com/mcp",
            "x",
        ] {
            assert!(Address::of(bad).is_err(), "{bad}");
        }
    }

    /// The query is a part of the address, but nobody else is told it.
    #[test]
    fn a_key_in_the_query_stays_here() {
        let address = Address::of("https://example.com/mcp?key=fake").unwrap();
        assert!(address.as_str().ends_with("?key=fake"));
        assert_eq!(address.resource().as_str(), "https://example.com/mcp");
    }

    #[test]
    fn the_text_of_a_server_is_masked_cleaned_and_cut() {
        let secrets = Secrets::default();
        assert!(!server_text("a\x1b[2Jb", &secrets).contains('\x1b'));
        let long = server_text(&"x".repeat(5000), &secrets);
        assert_eq!(long.chars().count(), MAX_SAID_CHARS);
        // Also a secret that the cut would leave a piece of.
        secrets.remember(vec!["fake-secret".to_owned()]);
        let quoted = format!("{}fake-secret", "x".repeat(MAX_SAID_CHARS - 6));
        assert!(!server_text(&quoted, &secrets).contains("fake"));
    }
}
