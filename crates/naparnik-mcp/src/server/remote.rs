//! A server over HTTP: its headers, its sign-in ([`crate::oauth`]) and how it says that it wants one.

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::sync::atomic::Ordering;

use http::header::AUTHORIZATION;
use http::{HeaderName, HeaderValue};
use naparnik_core::config::{EnvTemplate, McpTransport};
use rmcp::service::{ClientInitializeError, ServiceError, ServiceExt as _};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

use super::{Conn, Live, McpServerState, Server, install_tls_provider};
use crate::launch::Problem;
use crate::oauth::{self, Address};
use crate::text;

/// How `rmcp` words a 401 without the header that names the way to sign in.
const BARE_401: &str = "HTTP 401";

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
            Ok(service) => Ok(Live { service }),
            Err(e) if !self.has_own_key() && refused_at_start(&e) => {
                Err(Problem::sign_in(self.name()))
            }
            Err(e) => Err(format!("{}: {e}", text::CONNECT_FAILED).into()),
        }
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

    /// The settings give the `Authorization` header: the server is not signed in to.
    pub(crate) fn has_own_key(&self) -> bool {
        let McpTransport::Http { headers, .. } = &self.config.transport else {
            return false;
        };
        let name = AUTHORIZATION.as_str();
        headers.keys().any(|key| key.eq_ignore_ascii_case(name))
    }

    /// `error` of a request says that the sign-in is missing or over.
    pub(super) fn wants_sign_in(&self, error: &ServiceError) -> bool {
        error.is_authorization_required() && !self.has_own_key()
    }

    /// After a failed call: `true` if the server wants a sign-in. It is disconnected then; the user
    /// signs in and it is connected again.
    pub(crate) async fn lost_sign_in(&self, error: &ServiceError) -> bool {
        if !self.wants_sign_in(error) {
            return false;
        }
        *self.conn.lock().await = Conn::Idle;
        self.set_state(McpServerState::NeedsSignIn(self.name().to_owned()));
        true
    }

    async fn disconnect(&self) {
        let old = std::mem::replace(&mut *self.conn.lock().await, Conn::Idle);
        if let Conn::Live(live) = old {
            live.stop().await;
        }
    }

    /// Connects again after a sign-in; the tools of the server.
    pub(crate) async fn reconnect(&self) -> Result<Vec<rmcp::model::Tool>, String> {
        self.disconnect().await;
        self.restarts.store(0, Ordering::Relaxed);
        self.start().await
    }

    /// The sign-in was removed.
    pub(crate) async fn signed_out(&self) {
        self.disconnect().await;
        self.set_state(McpServerState::NeedsSignIn(self.name().to_owned()));
    }
}

/// The server answered the first request with "sign in" (401, or 403 for a sign-in with too few
/// rights).
fn refused_at_start(error: &ClientInitializeError) -> bool {
    if error.is_authorization_required() || error.auth_challenge().is_some() {
        return true;
    }
    let mut source: Option<&(dyn Error + 'static)> = Some(error);
    while let Some(current) = source {
        if current.to_string().contains(BARE_401) {
            return true;
        }
        source = current.source();
    }
    false
}
