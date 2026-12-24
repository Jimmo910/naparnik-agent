//! A server over HTTP: its headers, its sign-in ([`crate::oauth`]) and how it says that it wants one.

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use http::header::AUTHORIZATION;
use http::{HeaderName, HeaderValue};
use naparnik_core::config::{EnvTemplate, McpTransport};
use rmcp::service::{ClientInitializeError, ServiceError, ServiceExt as _};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransportConfig, StreamableHttpError,
};
use rmcp::transport::{DynamicTransportError, StreamableHttpClientTransport};

use super::{Conn, Live, McpServerState, Server, install_tls_provider};
use crate::launch::Problem;
use crate::oauth::{self, Address, Records};
use crate::text;

/// How `rmcp` words a 401 without the header that names the way to sign in.
const BARE_401: &str = "HTTP 401";

/// A server refused a request: it does not know who asks.
struct Refusal {
    /// The header that says how to sign in.
    challenge: Option<String>,
}

impl Refusal {
    /// 401, or 403 for a sign-in with too few rights, as the answer to the first request.
    fn at_start(error: &ClientInitializeError) -> Option<Self> {
        let bare = match error {
            ClientInitializeError::LegacyFallbackFailed { fallback, .. } => {
                return Self::at_start(fallback);
            }
            ClientInitializeError::TransportError { error, .. } => is_bare_401(error),
            _ => false,
        };
        let challenge = error.auth_challenge().map(str::to_owned);
        let refused = bare || challenge.is_some() || error.is_authorization_required();
        refused.then_some(Self { challenge })
    }

    /// 401 as the answer to a later request. (403 may be about one tool only.)
    fn later(error: &ServiceError) -> Option<Self> {
        let bare = matches!(error, ServiceError::TransportSend(error) if is_bare_401(error));
        let refused = bare || error.is_authorization_required();
        refused.then(|| Self {
            challenge: error.auth_challenge().map(str::to_owned),
        })
    }
}

fn is_bare_401(error: &DynamicTransportError) -> bool {
    let mut source: Option<&(dyn Error + 'static)> = Some(error.error.as_ref());
    while let Some(current) = source {
        if let Some(StreamableHttpError::UnexpectedServerResponse(answer)) =
            current.downcast_ref::<StreamableHttpError<reqwest::Error>>()
        {
            // The rest is what the server wrote.
            return answer.starts_with(BARE_401);
        }
        source = current.source();
    }
    false
}

impl Server {
    /// The headers of the settings with their values.
    fn expand_headers(
        &self,
        headers: &BTreeMap<String, EnvTemplate>,
    ) -> Result<HashMap<HeaderName, HeaderValue>, String> {
        let mut map = HashMap::with_capacity(headers.len());
        for (name, template) in headers {
            let value = template
                .expand(self.context.env.as_ref())
                .map_err(|e| e.to_string())?;
            self.remember_secrets(template, &value);
            let header = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| format!("{}: {name}", text::BAD_HEADER))?;
            let mut header_value = HeaderValue::from_str(value.expose())
                .map_err(|_| format!("{}: {name}", text::BAD_HEADER))?;
            header_value.set_sensitive(true);
            map.insert(header, header_value);
        }
        Ok(map)
    }

    /// Connects with the stored sign-in, if there is one for this address.
    pub(super) async fn connect_http(
        &self,
        url: &str,
        headers: &BTreeMap<String, EnvTemplate>,
    ) -> Result<Live, Problem> {
        let headers = self.expand_headers(headers)?;
        install_tls_provider();
        self.remember_tried_sign_in();
        let config = StreamableHttpClientTransportConfig::with_uri(url).custom_headers(headers);
        let client = self.client.clone();
        let served = match self.stored_sign_in(url).await? {
            Some(signed_in) => {
                let transport = StreamableHttpClientTransport::with_client(signed_in, config);
                client.serve(transport).await
            }
            None => {
                let transport = StreamableHttpClientTransport::from_config(config);
                client.serve(transport).await
            }
        };
        match served {
            Ok(service) => Ok(self.live(service)),
            Err(error) => {
                let refusal = Refusal::at_start(&error);
                let error = format!("{}: {error}", text::CONNECT_FAILED);
                Err(self.refused(refusal, error).await)
            }
        }
    }

    /// Why the tools could not be listed.
    pub(super) async fn not_listed(&self, error: &ServiceError) -> Problem {
        let refusal = Refusal::later(error);
        let error = format!("{}: {error}", text::LIST_FAILED);
        self.refused(refusal, error).await
    }

    /// The problem behind `error`: a sign-in is missing only if one can help.
    async fn refused(&self, refusal: Option<Refusal>, error: String) -> Problem {
        let Some(refusal) = refusal else {
            return error.into();
        };
        match self.sign_in_helps(&refusal).await {
            Ok(()) => Problem::sign_in(self.name()),
            Err(why) => format!("{why} ({error})").into(),
        }
    }

    /// Whether the user can do something about `refusal` by signing in; if not, why.
    async fn sign_in_helps(&self, refusal: &Refusal) -> Result<(), String> {
        if self.has_own_key() {
            return Err(text::KEY_REFUSED.to_owned());
        }
        let McpTransport::Http { url, .. } = &self.config.transport else {
            return Err(text::NOT_LET_IN.to_owned());
        };
        let address = Address::of(url).map_err(|why| format!("{}, {why}", text::NOT_LET_IN))?;
        let Some(records) = self.records() else {
            return Err(text::NOT_LET_IN.to_owned());
        };
        let challenge = refusal.challenge.as_deref();
        if records.mark(&address).is_some()
            || oauth::is_offered(&address, challenge, &self.secrets).await
        {
            return Ok(());
        }
        Err(text::NOT_LET_IN_NO_OAUTH.to_owned())
    }

    async fn stored_sign_in(
        &self,
        url: &str,
    ) -> Result<Option<rmcp::transport::auth::AuthClient<reqwest::Client>>, String> {
        let (Some(records), Ok(address), false) =
            (&self.context.records, Address::of(url), self.has_own_key())
        else {
            return Ok(None);
        };
        oauth::signed_in(&address, records, &self.secrets).await
    }

    /// Signs the user in at `address`, which is this server's; what is sent and received for it is masked
    /// from then on as the other secrets of the server are.
    pub(crate) async fn sign_in(
        &self,
        address: &Address,
        records: &Records,
        opened: impl FnMut(&str) + Send,
    ) -> Result<(), String> {
        let McpTransport::Http {
            oauth_client_id, ..
        } = &self.config.transport
        else {
            return Err(text::SIGN_IN_ONLY_HTTP.to_owned());
        };
        let id = oauth_client_id.as_deref();
        let end = oauth::sign_in(address, id, records, &self.secrets, opened).await;
        end.map_err(|why| self.clean(&why))
    }

    /// The settings give the `Authorization` header: the server is not signed in to.
    pub(crate) fn has_own_key(&self) -> bool {
        let McpTransport::Http { headers, .. } = &self.config.transport else {
            return false;
        };
        let name = AUTHORIZATION.as_str();
        headers.keys().any(|key| key.eq_ignore_ascii_case(name))
    }

    /// Its address, if it is one to sign in to: over HTTP and without a key of its own.
    pub(crate) fn sign_in_address(&self) -> Option<Address> {
        match &self.config.transport {
            McpTransport::Http { url, .. } if !self.has_own_key() => Address::of(url).ok(),
            _ => None,
        }
    }

    /// The sign-in stored now.
    fn stored_mark(&self) -> Option<String> {
        self.records()?.mark(&self.sign_in_address()?)
    }

    fn remember_tried_sign_in(&self) {
        let mark = self.stored_mark();
        *self
            .sign_in_tried
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = mark;
    }

    /// The server waits for a sign-in, and since the last attempt there is a new one: of another
    /// `naparnik` or of `naparnik mcp login`.
    pub(super) fn has_new_sign_in(&self) -> bool {
        if !matches!(self.state(), McpServerState::NeedsSignIn(_)) {
            return false;
        }
        let stored = self.stored_mark();
        let tried = self
            .sign_in_tried
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        stored.is_some() && stored != *tried
    }

    /// Connects now if the next call would: after a sign-in elsewhere, or when the last reconnection
    /// was given up.
    pub(crate) async fn pick_up(self: &Arc<Self>) {
        let due = || self.state() == McpServerState::Disconnected || self.has_new_sign_in();
        if !due() {
            return;
        }
        let mut conn = self.conn.lock().await;
        // Whoever had the connection may have done it.
        if due() {
            // The state says how it ended.
            let _ = self.start_on(&mut conn).await;
        }
    }

    /// After a failed call on the connection `connection`: `true` if the server wants a sign-in. That
    /// connection is closed then; a later one stays. [`Server::peer`] knows how to go on.
    pub(crate) async fn lost_sign_in(&self, error: &ServiceError, connection: usize) -> bool {
        let Some(refusal) = Refusal::later(error) else {
            return false;
        };
        if self.sign_in_helps(&refusal).await.is_err() {
            return false;
        }
        let mut conn = self.conn.lock().await;
        if matches!(&*conn, Conn::Live(live) if live.id == connection) {
            self.sign_in_needed(&mut conn);
        }
        true
    }

    /// Connects again after a sign-in; the warnings about its tools. Given up at any point, it leaves
    /// the server disconnected, and the next call connects.
    pub(crate) async fn reconnect(self: &Arc<Self>) -> Result<Vec<String>, String> {
        let mut conn = self.conn.lock().await;
        if matches!(*conn, Conn::Stopped) {
            return Err(text::KILLED.to_owned());
        }
        let down = Conn::Down { restart_left: true };
        let old = std::mem::replace(&mut *conn, down);
        self.set_state(McpServerState::Disconnected);
        self.restarts.store(0, Ordering::Relaxed);
        if let Conn::Live(live) = old {
            live.stop().await;
        }
        self.start_on(&mut conn).await
    }

    /// The sign-in was removed.
    pub(crate) async fn signed_out(&self) {
        let mut conn = self.conn.lock().await;
        if matches!(*conn, Conn::Stopped) {
            return;
        }
        let old = std::mem::replace(&mut *conn, Conn::Idle);
        self.set_state(McpServerState::NeedsSignIn(self.name().to_owned()));
        if let Conn::Live(live) = old {
            live.stop().await;
        }
    }
}
