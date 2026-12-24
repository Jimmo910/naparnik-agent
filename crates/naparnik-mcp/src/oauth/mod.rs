//! The sign-in to an HTTP server through the browser (OAuth 2.1 with PKCE, the authorization part of
//! the MCP specification). `rmcp` has the protocol; here are the parts that touch the user's
//! computer: where the sign-ins lie ([`store`]), which addresses are talked to ([`requests`]) and the
//! listener the browser comes back to ([`listener`]).
//!
//! Only the user starts a sign-in (`/mcp login`, `naparnik mcp login`): no tool does.

mod listener;
mod requests;
mod store;

use std::error::Error as _;
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::display::sanitize;
use reqwest::Url;
use rmcp::transport::AuthorizationManager;
use rmcp::transport::auth::{
    AuthClient, AuthError, AuthorizationMetadata, AuthorizationRequest, AuthorizationSession,
    OAuthClientConfig,
};

use crate::secrets::Secrets;
use crate::text;
use listener::{Answer, Listener};
use requests::GuardedHttp;
use store::RecordStore;
pub(crate) use store::Records;

/// How long the user has to sign in in the browser.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(5 * 60);
/// The name the authorization server shows for the program.
const CLIENT_NAME: &str = "Naparnik Agent";
/// Longest text of a server in an error, in characters.
const MAX_SERVER_TEXT: usize = 500;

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
        Ok(Self(url))
    }

    pub(crate) fn as_str(&self) -> &str {
        self.0.as_str()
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

/// `message` with what a server wrote in it: control characters escaped, long text cut.
fn server_text(message: &str) -> String {
    let clean = sanitize(message);
    if clean.chars().count() <= MAX_SERVER_TEXT {
        return clean.into_owned();
    }
    let mut cut: String = clean.chars().take(MAX_SERVER_TEXT - 1).collect();
    cut.push('…');
    cut
}

fn describe(error: &AuthError) -> String {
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
    server_text(&message)
}

fn failed(error: &AuthError) -> String {
    match error {
        AuthError::PkceUnsupported => text::NO_PKCE.to_owned(),
        _ => format!("{}: {}", text::SIGN_IN_FAILED, describe(error)),
    }
}

async fn manager(address: &Address) -> Result<AuthorizationManager, String> {
    let http = Arc::new(GuardedHttp::new(&address.0)?);
    AuthorizationManager::new_with_oauth_http_client(address.as_str(), http)
        .await
        .map_err(|e| failed(&e))
}

/// Every address the browser or the program would go to is safe to go to.
fn check_endpoints(metadata: &AuthorizationMetadata, address: &Address) -> Result<(), String> {
    let endpoints = [
        Some(&metadata.authorization_endpoint),
        Some(&metadata.token_endpoint),
        metadata.registration_endpoint.as_ref(),
    ];
    for endpoint in endpoints.into_iter().flatten() {
        if !Url::parse(endpoint).is_ok_and(|url| allowed(&url, &address.0)) {
            return Err(text::unsafe_endpoint(&server_text(endpoint)));
        }
    }
    Ok(())
}

/// The id of this program at the authorization server, and the secret that came with it.
struct ClientId {
    id: String,
    secret: Option<String>,
}

/// The client id of the settings, or a new one if the server registers clients itself.
async fn client_id(
    manager: &mut AuthorizationManager,
    configured: Option<&str>,
    can_register: bool,
    redirect: &str,
    scopes: &[&str],
) -> Result<ClientId, String> {
    if let Some(id) = configured {
        return Ok(ClientId {
            id: id.to_owned(),
            secret: None,
        });
    }
    if !can_register {
        return Err(text::NEEDS_CLIENT_ID.to_owned());
    }
    let registered = manager
        .register_client(CLIENT_NAME, redirect, scopes)
        .await
        .map_err(|e| failed(&e))?;
    Ok(ClientId {
        id: registered.client_id,
        secret: registered.client_secret,
    })
}

/// Signs in to the server at `address`: `opened` gets the address for the browser, then this waits
/// for the browser to come back. The sign-in is stored only when all of it went well; dropping the
/// future gives it up.
pub(crate) async fn sign_in(
    address: &Address,
    configured_id: Option<&str>,
    records: &Records,
    opened: impl FnOnce(&str) + Send,
) -> Result<(), String> {
    let mut manager = manager(address).await?;
    let found = manager.resolve_metadata().await.map_err(|e| failed(&e))?;
    if !found.source.is_discovered() {
        return Err(text::NO_OAUTH.to_owned());
    }
    check_endpoints(&found.metadata, address)?;
    let can_register = found.metadata.registration_endpoint.is_some();
    manager.set_metadata(found.metadata);

    let listener = Listener::bind()
        .await
        .map_err(|e| format!("{}: {e}", text::NO_LISTENER))?;
    let redirect = listener.redirect().to_owned();
    let scopes = manager.select_initial_scopes(&[]).await;
    let scope_refs: Vec<&str> = scopes.iter().map(String::as_str).collect();
    let client = client_id(
        &mut manager,
        configured_id,
        can_register,
        &redirect,
        &scope_refs,
    )
    .await?;
    let store = RecordStore::new(
        records.clone(),
        address.clone(),
        client.secret.clone(),
        Secrets::default(),
    );
    manager.set_credential_store(store);

    let mut request = AuthorizationRequest::new(redirect)
        .with_preregistered_client(client.id)
        .with_initial_scope_selection()
        .with_scopes(scopes);
    if let Some(secret) = client.secret {
        request = request.with_client_secret(secret);
    }
    let session = AuthorizationSession::new(manager, request)
        .await
        .map_err(|(_, e)| failed(&e))?;
    finish(&session, listener, opened).await
}

/// The browser's part and the exchange of the code it brings for the tokens.
async fn finish(
    session: &AuthorizationSession,
    listener: Listener,
    opened: impl FnOnce(&str) + Send,
) -> Result<(), String> {
    let url = Url::parse(&session.auth_url).map_err(|e| format!("{}: {e}", text::BAD_ADDRESS))?;
    let state = url.query_pairs().find(|(name, _)| name == "state");
    let state = state.map(|(_, value)| value.into_owned());
    let Some(state) = state.filter(|state| !state.is_empty()) else {
        return Err(text::SIGN_IN_FAILED.to_owned());
    };
    opened(&session.auth_url);
    let answer = tokio::time::timeout(SIGN_IN_LIMIT, listener.wait(&state))
        .await
        .map_err(|_| text::sign_in_timeout(SIGN_IN_LIMIT.as_secs() / 60))?
        .map_err(|e| format!("{}: {e}", text::NO_LISTENER))?;
    match answer {
        Answer::Refused(why) => Err(format!("{}: {}", text::REFUSED, server_text(&why))),
        Answer::Code { code, issuer } => session
            .handle_callback_with_issuer(&code, &state, issuer.as_deref())
            .await
            .map(drop)
            .map_err(|e| failed(&e)),
    }
}

/// The HTTP client for the server at `address` with its stored sign-in; `None` when there is none, or
/// it is not from the authorization server the address names now.
pub(crate) async fn signed_in(
    address: &Address,
    records: &Records,
    secrets: &Secrets,
) -> Result<Option<AuthClient<reqwest::Client>>, String> {
    let Some(record) = records.load(address)? else {
        return Ok(None);
    };
    let secret = record.client_secret.clone();
    let id = record.credentials.client_id.clone();
    let mut manager = manager(address).await?;
    let store = RecordStore::new(
        records.clone(),
        address.clone(),
        secret.clone(),
        secrets.clone(),
    );
    manager.set_credential_store(store);
    let known = manager.initialize_from_store().await;
    if !known.map_err(|e| failed(&e))? {
        return Ok(None);
    }
    if let Some(secret) = secret {
        let config = OAuthClientConfig::new(id, address.as_str()).with_client_secret(secret);
        manager.configure_client(config).map_err(|e| failed(&e))?;
    }
    let client = requests::mcp_client()?;
    Ok(Some(AuthClient::new(client, manager)))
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
            "x",
        ] {
            assert!(Address::of(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_endpoint_is_checked() {
        let check = |base: &str, authorize: &str, token: &str, register: Option<&str>| {
            let mut metadata = AuthorizationMetadata::default();
            metadata.authorization_endpoint = authorize.to_owned();
            metadata.token_endpoint = token.to_owned();
            metadata.registration_endpoint = register.map(str::to_owned);
            check_endpoints(&metadata, &Address::of(base).unwrap())
        };
        let (remote, local) = ("https://example.com/mcp", "http://127.0.0.1:1/mcp");
        let (good, plain) = ("https://example.org/x", "http://example.org/x");
        let here = "http://127.0.0.1:2/x";
        assert!(check(remote, good, good, Some(good)).is_ok());
        assert!(check(local, here, here, Some(here)).is_ok());
        for bad in [plain, here, "file:///etc/x", "javascript:alert(1)", ""] {
            assert!(check(remote, bad, good, None).is_err(), "{bad}");
            assert!(check(remote, good, bad, None).is_err(), "{bad}");
            assert!(check(remote, good, good, Some(bad)).is_err(), "{bad}");
        }
        assert!(check(local, plain, here, None).is_err());
    }

    #[test]
    fn the_text_of_a_server_is_cleaned_and_cut() {
        assert!(!server_text("a\x1b[2Jb").contains('\x1b'));
        let long = server_text(&"x".repeat(5000));
        assert_eq!(long.chars().count(), MAX_SERVER_TEXT);
    }
}
