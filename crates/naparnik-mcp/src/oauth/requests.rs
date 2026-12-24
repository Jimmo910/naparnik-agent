//! The HTTP requests of a sign-in, and the client that carries the token to the server.

use std::net::{SocketAddr, ToSocketAddrs as _};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::{Client, Method, StatusCode, Url};
use rmcp::transport::OAuthAddressPolicy;
use rmcp::transport::auth::{
    OAuthHttpClient, OAuthHttpClientError, OAuthHttpClientFuture, OAuthHttpRequest,
};
use serde_json::Value;

use super::{allowed, is_loopback};
use crate::server::install_tls_provider;
use crate::text;

const REQUEST_LIMIT: Duration = Duration::from_secs(30);
/// Longest answer that is read.
const MAX_BODY: usize = 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
/// The fields of a token answer that are used. Others (an `id_token`) may be secret too: nothing after
/// this sees them.
const TOKEN_FIELDS: [&str; 5] = [
    "access_token",
    "token_type",
    "expires_in",
    "refresh_token",
    "scope",
];

/// Talks to the addresses the metadata of a server names: only over `https` (`http` on this computer),
/// never to this computer or a link-local address on the word of another one, and without following
/// redirects. A server in the same private network is allowed: that is where company servers are.
pub(super) struct GuardedHttp {
    client: Client,
    base: Url,
    policy: OAuthAddressPolicy,
}

impl GuardedHttp {
    pub(super) fn new(base: &Url) -> Result<Self, String> {
        install_tls_provider();
        let policy = OAuthAddressPolicy::new(base).allowing_private_addresses();
        let client = Client::builder()
            .timeout(REQUEST_LIMIT)
            .redirect(Policy::none())
            .dns_resolver(Arc::new(FilteredNames(policy)))
            .build()
            .map_err(|e| format!("{}: {e}", text::SIGN_IN_FAILED))?;
        Ok(Self {
            client,
            base: base.clone(),
            policy,
        })
    }

    fn allows(&self, url: &Url) -> bool {
        let foreign = is_loopback(url) && !is_loopback(&self.base);
        allowed(url, &self.base) && !foreign && self.policy.allows_url(url)
    }

    async fn send(
        &self,
        request: http::Request<Vec<u8>>,
    ) -> Result<http::Response<Vec<u8>>, OAuthHttpClientError> {
        let request = reqwest::Request::try_from(request)?;
        if !self.allows(request.url()) {
            return Err(text::unsafe_endpoint(request.url().as_str()).into());
        }
        let posted = request.method() == Method::POST;
        let mut response = self.client.execute(request).await?;
        let mut answer = http::Response::builder().status(response.status());
        for (name, value) in response.headers() {
            answer = answer.header(name, value);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(text::ANSWER_TOO_LONG.into());
            }
            body.extend_from_slice(&chunk);
        }
        if posted {
            body = without_other_fields(body);
        }
        Ok(answer.body(body)?)
    }
}

impl OAuthHttpClient for GuardedHttp {
    fn execute(&self, request: OAuthHttpRequest) -> OAuthHttpClientFuture<'_> {
        Box::pin(self.send(request.request))
    }
}

/// `body` with only the [`TOKEN_FIELDS`], if it is an answer with a token.
fn without_other_fields(body: Vec<u8>) -> Vec<u8> {
    match serde_json::from_slice(&body) {
        Ok(Value::Object(mut fields)) if fields.contains_key("access_token") => {
            fields.retain(|name, _| TOKEN_FIELDS.contains(&name.as_str()));
            Value::Object(fields).to_string().into_bytes()
        }
        _ => body,
    }
}

/// Names resolve only to the addresses the policy allows. `localhost` gets here only as the name of a
/// proxy: [`GuardedHttp::allows`] has refused it as a target.
struct FilteredNames(OAuthAddressPolicy);

impl Resolve for FilteredNames {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = self.0;
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let proxy = host.eq_ignore_ascii_case("localhost");
            let lookup = move || (host.as_str(), 0).to_socket_addrs();
            let found = tokio::task::spawn_blocking(lookup).await??;
            let good: Vec<SocketAddr> = found
                .filter(|address| proxy || policy.allows_resolved_ip(address.ip()))
                .collect();
            if good.is_empty() {
                return Err(text::ADDRESS_REFUSED.into());
            }
            Ok(Box::new(good.into_iter()) as Addrs)
        })
    }
}

/// The client for the MCP requests that carry a token. Like the one `rmcp` makes itself, it follows
/// only redirects that keep the request and stay at the origin: the token goes nowhere else.
pub(super) fn mcp_client() -> Result<Client, String> {
    install_tls_provider();
    let same_origin = Policy::custom(|attempt| {
        let keeps_body = matches!(
            attempt.status(),
            StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT
        );
        let first = attempt.previous().first().map(Url::origin);
        if !keeps_body || first != Some(attempt.url().origin()) {
            attempt.stop()
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error(text::TOO_MANY_REDIRECTS)
        } else {
            attempt.follow()
        }
    });
    Client::builder()
        .pool_max_idle_per_host(0)
        .redirect(same_origin)
        .build()
        .map_err(|e| format!("{}: {e}", text::CONNECT_FAILED))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_go_only_to_safe_addresses() {
        let http = |base: &str| GuardedHttp::new(&Url::parse(base).unwrap()).unwrap();
        let allows = |http: &GuardedHttp, url: &str| http.allows(&Url::parse(url).unwrap());
        let remote = http("https://example.com/mcp");
        for good in ["https://example.org/token", "https://10.0.0.5/token"] {
            assert!(allows(&remote, good), "{good}");
        }
        for bad in [
            "http://example.org/token",
            "http://127.0.0.1:1/token",
            "https://127.0.0.1/token",
            "https://localhost/token",
            "https://169.254.169.254/latest",
        ] {
            assert!(!allows(&remote, bad), "{bad}");
        }
        let local = http("http://127.0.0.1:1/mcp");
        assert!(allows(&local, "http://127.0.0.1:2/token"));
        assert!(!allows(&local, "http://example.org/token"));
    }

    #[test]
    fn a_token_answer_keeps_only_what_is_used() {
        let answer = br#"{"access_token":"a","id_token":"b","expires_in":5}"#;
        let kept: Value = serde_json::from_slice(&without_other_fields(answer.to_vec())).unwrap();
        assert_eq!(
            kept,
            serde_json::json!({"access_token": "a", "expires_in": 5})
        );
        for other in [&br#"{"client_id":"c"}"#[..], b"not json"] {
            assert_eq!(without_other_fields(other.to_vec()), other);
        }
    }
}
