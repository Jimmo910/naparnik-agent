//! The HTTP requests of a sign-in, and the client that carries the token to the server.

use std::net::{SocketAddr, ToSocketAddrs as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use naparnik_core::proxy::ProxyChoice;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH};
use reqwest::redirect::Policy;
use reqwest::{Client, ClientBuilder, Method, Proxy, StatusCode, Url};
use rmcp::transport::OAuthAddressPolicy;
use rmcp::transport::auth::{
    OAuthHttpClient, OAuthHttpClientError, OAuthHttpClientFuture, OAuthHttpRequest,
};
use serde_json::Value;

use super::renewal::{Cause, Renewal, Step};
use super::{allowed, is_loopback};
use crate::secrets::Secrets;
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

/// The fields of our forms that are secret.
const SENT_SECRETS: [&str; 4] = ["code", "code_verifier", "client_secret", "refresh_token"];
/// The fields of an answer that are secret.
const RECEIVED_SECRETS: [&str; 5] = [
    "access_token",
    "refresh_token",
    "id_token",
    "client_secret",
    "registration_access_token",
];
/// What a server answers that does not know the client (RFC 6749, 5.2).
const CLIENT_REFUSED: [&str; 2] = ["invalid_client", "unauthorized_client"];
/// The other refusals of a refresh that the same request would get again. We send no `scope` with it, so
/// `invalid_scope` is about the rights the token was given with. Only a new sign-in helps.
const REFRESH_REFUSED: [&str; 4] = [
    "invalid_request",
    "invalid_scope",
    "invalid_target",
    "unsupported_grant_type",
];
/// The only refusal of a refresh that `rmcp` takes for one.
const INVALID_GRANT: &str = "invalid_grant";

/// Whether `error`, a code of an authorization server, is about the client and not about the user.
pub(super) fn is_client_refused(error: &str) -> bool {
    CLIENT_REFUSED.contains(&error)
}

/// The server cannot answer for now, whatever the body says about the request.
fn is_passing(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_EARLY | StatusCode::TOO_MANY_REQUESTS
        )
}

/// What `rmcp` gets in place of an answer to a refresh that failed for now: it repeats the `mark` in its
/// error and nothing else.
fn marked(mark: &str) -> Result<http::Response<Vec<u8>>, OAuthHttpClientError> {
    let error = serde_json::json!({ "error": mark });
    let answer = http::Response::builder().status(StatusCode::BAD_REQUEST);
    Ok(answer.body(error.to_string().into_bytes())?)
}

/// Talks to the addresses the metadata of a server names: only over `https` (`http` on this computer),
/// never to this computer or a link-local address on the word of another one, and without following
/// redirects. A server in the same private network is allowed: that is where company servers are.
/// Behind a proxy it is the proxy that finds the address of a name, so a name is not checked there; an
/// address in place of a name is.
///
/// It sees every secret of a sign-in on its way and remembers it for the texts. An answer that is an
/// error gets to `rmcp`, and so into its errors and its log, without them.
pub(super) struct GuardedHttp {
    client: Client,
    base: Url,
    policy: OAuthAddressPolicy,
    secrets: Secrets,
    client_refused: Arc<AtomicBool>,
    renewal: Renewal,
}

impl GuardedHttp {
    pub(super) fn new(
        base: &Url,
        secrets: Secrets,
        proxy: &Arc<ProxyChoice>,
    ) -> Result<Self, String> {
        install_tls_provider();
        let policy = OAuthAddressPolicy::new(base).allowing_private_addresses();
        let client = Client::builder()
            .timeout(REQUEST_LIMIT)
            .redirect(Policy::none())
            .dns_resolver(Arc::new(FilteredNames(policy)));
        let client = through(proxy, client)
            .build()
            .map_err(|e| format!("{}: {e}", text::SIGN_IN_FAILED))?;
        Ok(Self {
            client,
            base: base.clone(),
            policy,
            secrets,
            client_refused: Arc::default(),
            renewal: Renewal::default(),
        })
    }

    /// Notes in `renewal` why a request for the metadata or for a new token failed.
    pub(super) fn noting(mut self, renewal: &Renewal) -> Self {
        self.renewal = renewal.clone();
        self
    }

    /// Set when the server has said that it does not know the client.
    pub(super) fn client_refused(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.client_refused)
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
        let form = Form::of(&request);
        let refresh = form.is_refresh();
        let step = if refresh {
            Step::Refresh
        } else if request.method() == Method::GET {
            Step::Metadata(request.url().host_str().unwrap_or_default().to_owned())
        } else {
            return self.exchange(request, &form).await;
        };
        let under_way = self.renewal.begin(step);
        let answer = self.exchange(request, &form).await;
        if refresh {
            return match self.no_token(&answer) {
                Some(cause) => marked(&under_way.no_token(cause)),
                None => answer,
            };
        }
        if let Some(cause) = self.no_metadata(&answer) {
            under_way.no_metadata(cause);
        }
        answer
    }

    /// Why `answer`, to a request for the metadata, says nothing about them, if that may pass: as `rmcp`
    /// sees it, which goes on after any other status.
    fn no_metadata(
        &self,
        answer: &Result<http::Response<Vec<u8>>, OAuthHttpClientError>,
    ) -> Option<Cause> {
        let status = match answer {
            Ok(answer) => answer.status(),
            // An address that is not asked is refused the next time too.
            Err(error) => {
                return Some(Cause::of(error.as_ref())).filter(|cause| *cause != Cause::Unusable);
            }
        };
        is_passing(status).then(|| Cause::answered(status, &Value::Null, &self.secrets))
    }

    /// Why `answer`, to a refresh, brings no token; `None`: it does, or the server refuses for good.
    fn no_token(
        &self,
        answer: &Result<http::Response<Vec<u8>>, OAuthHttpClientError>,
    ) -> Option<Cause> {
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => return Some(Cause::of(error.as_ref())),
        };
        let body: Value = serde_json::from_slice(answer.body()).unwrap_or_default();
        if answer.status().is_success() {
            return body["access_token"].is_null().then_some(Cause::Unusable);
        }
        let refused = !is_passing(answer.status()) && body["error"] == INVALID_GRANT;
        (!refused).then(|| Cause::answered(answer.status(), &body, &self.secrets))
    }

    async fn exchange(
        &self,
        request: reqwest::Request,
        form: &Form,
    ) -> Result<http::Response<Vec<u8>>, OAuthHttpClientError> {
        if !self.allows(request.url()) {
            return Err(text::unsafe_endpoint(request.url().as_str()).into());
        }
        let posted = request.method() == Method::POST;
        self.secrets.remember(form.secrets());
        let mut response = self.client.execute(request).await?;
        let status = response.status();
        let mut answer = http::Response::builder().status(status);
        for (name, value) in response.headers() {
            // The body changes below.
            if name != CONTENT_LENGTH {
                answer = answer.header(name, value);
            }
        }
        let mut body = match body_of(&mut response).await {
            // The status of an error says enough without its text.
            Err(_) if !status.is_success() => Vec::new(),
            body => body?,
        };
        if posted {
            self.secrets.remember(received_secrets(&body));
            body = if status.is_success() {
                without_other_fields(body)
            } else if is_passing(status) {
                self.masked(&body)
                    .map_or_else(|text| text, |error| error.to_string().into_bytes())
            } else {
                self.refusal(&body, form)
            };
        }
        Ok(answer.body(body)?)
    }

    /// The answer `body`, an error, without the secrets the server quotes; `Err`: it is no JSON.
    fn masked(&self, body: &[u8]) -> Result<Value, Vec<u8>> {
        let Ok(mut error) = serde_json::from_slice(body) else {
            let clean = self.secrets.redact(&String::from_utf8_lossy(body));
            return Err(clean.into_bytes());
        };
        mask(&mut error, &self.secrets);
        Ok(error)
    }

    /// The answer `body`, an error that is no passing one, [`Self::masked`]. That the client is unknown
    /// is noted. `rmcp` takes that and the [`REFRESH_REFUSED`] for a passing failure of a refresh, so there
    /// it reads that the tokens are not accepted, which has the same end: the user signs in again. It reads
    /// nothing else then: with a description it cannot parse, a refusal would be a passing failure too.
    fn refusal(&self, body: &[u8], form: &Form) -> Vec<u8> {
        let mut error = match self.masked(body) {
            Ok(error) => error,
            Err(text) => return text,
        };
        let code = error["error"].as_str().unwrap_or_default();
        let of_client = is_client_refused(code);
        let for_good = of_client || code == INVALID_GRANT || REFRESH_REFUSED.contains(&code);
        if of_client {
            self.client_refused.store(true, Ordering::Relaxed);
        }
        if for_good && form.is_refresh() {
            error = serde_json::json!({ "error": INVALID_GRANT });
        }
        error.to_string().into_bytes()
    }
}

/// Masks the secrets in what `value` says, however its JSON was escaped.
fn mask(value: &mut Value, secrets: &Secrets) {
    match value {
        Value::Null | Value::Bool(_) => {}
        Value::Number(number) => {
            let said = number.to_string();
            let clean = secrets.redact(&said);
            if clean != said {
                *value = clean.into();
            }
        }
        Value::String(said) => *said = secrets.redact(said),
        Value::Array(items) => items.iter_mut().for_each(|item| mask(item, secrets)),
        Value::Object(fields) => {
            let masked = std::mem::take(fields).into_iter().map(|(name, mut said)| {
                mask(&mut said, secrets);
                (secrets.redact(&name), said)
            });
            *fields = masked.collect();
        }
    }
}

async fn body_of(response: &mut reqwest::Response) -> Result<Vec<u8>, OAuthHttpClientError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err(text::ANSWER_TOO_LONG.into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The fields of a request we send.
struct Form {
    fields: Vec<(String, String)>,
    /// The client id with its secret, if they go in the header.
    basic: Option<String>,
}

impl Form {
    fn of(request: &reqwest::Request) -> Self {
        let body = request.body().and_then(reqwest::Body::as_bytes);
        let mut query = Url::parse("http://localhost/").ok();
        if let Some(url) = &mut query {
            url.set_query(body.and_then(|body| std::str::from_utf8(body).ok()));
        }
        let pairs = query.iter().flat_map(Url::query_pairs);
        let header = request.headers().get(AUTHORIZATION);
        let header = header.and_then(|value| value.to_str().ok());
        Self {
            fields: pairs
                .into_iter()
                .map(|(n, v)| (n.into(), v.into()))
                .collect(),
            basic: header.and_then(|value| Some(value.split_once(' ')?.1.to_owned())),
        }
    }

    fn field(&self, wanted: &str) -> Option<&str> {
        let found = self.fields.iter().find(|(name, _)| name == wanted);
        found.map(|(_, value)| value.as_str())
    }

    fn is_refresh(&self) -> bool {
        self.field("grant_type") == Some("refresh_token")
    }

    fn secrets(&self) -> Vec<String> {
        let sent = SENT_SECRETS.iter().filter_map(|name| self.field(name));
        sent.map(str::to_owned).chain(self.basic.clone()).collect()
    }
}

fn received_secrets(body: &[u8]) -> Vec<String> {
    let answer: Value = serde_json::from_slice(body).unwrap_or_default();
    let secret = |name: &&str| answer.get(*name)?.as_str().map(str::to_owned);
    RECEIVED_SECRETS.iter().filter_map(secret).collect()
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

/// `builder` with the proxy settings of the system, if there are any; without them the client reads the
/// proxy variables itself.
fn through(proxy: &Arc<ProxyChoice>, builder: ClientBuilder) -> ClientBuilder {
    if !proxy.system().is_set() {
        return builder;
    }
    let proxy = Arc::clone(proxy);
    builder.proxy(Proxy::custom(move |url| {
        proxy.for_url(url).map(str::to_owned)
    }))
}

/// The client for the MCP requests, with a token or without. Like the one `rmcp` makes itself, it follows
/// only redirects that keep the request and stay at the origin. `reqwest` takes the token itself out of
/// a request to another origin; this policy keeps the rest at home too: the arguments of the call, the
/// session id and the headers of the settings, which may be keys.
pub(crate) fn mcp_client(proxy: &Arc<ProxyChoice>) -> Result<Client, String> {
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
    let client = Client::builder()
        .pool_max_idle_per_host(0)
        .redirect(same_origin);
    through(proxy, client)
        .build()
        .map_err(|e| format!("{}: {e}", text::CONNECT_FAILED))
}

#[cfg(test)]
mod tests {
    use super::*;

    const REMOTE: &str = "https://example.com/mcp";

    fn guarded(base: &str, proxy: ProxyChoice) -> GuardedHttp {
        let base = Url::parse(base).unwrap();
        GuardedHttp::new(&base, Secrets::default(), &Arc::new(proxy)).unwrap()
    }

    /// The requests of a sign-in and those of the server take the system's proxy, but not to the hosts
    /// it excepts.
    #[tokio::test]
    async fn the_proxy_of_the_system_is_used() {
        use naparnik_core::proxy::{SystemProxy, WindowsValues};
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let values = WindowsValues {
            enabled: true,
            server: listener.local_addr().unwrap().to_string(),
            bypass: "*.invalid".to_owned(),
            ..WindowsValues::default()
        };
        let env = std::collections::HashMap::<String, String>::new();
        let proxy = ProxyChoice::new(&env, || SystemProxy::of_windows(&values));
        // The first line of each request; the proxy lets none through.
        let heard = async {
            let mut lines = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut start = vec![0; 1024];
                let read = stream.read(&mut start).await.unwrap();
                let start = String::from_utf8_lossy(&start[..read]).into_owned();
                lines.push(start.lines().next().unwrap_or_default().to_owned());
                let answer = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n";
                stream.write_all(answer).await.unwrap();
            }
            lines
        };
        let http = guarded(REMOTE, proxy.clone());
        let client = mcp_client(&Arc::new(proxy)).unwrap();
        let asked = async {
            let request = http::Request::get("https://example.org/token");
            assert!(http.send(request.body(Vec::new()).unwrap()).await.is_err());
            let answer = client.get("http://example.com/mcp").send().await;
            assert_eq!(answer.unwrap().status(), StatusCode::FORBIDDEN);
            assert!(client.get("https://server.invalid/").send().await.is_err());
        };
        let both = async { tokio::join!(heard, asked) };
        let limit = Duration::from_secs(20);
        let (lines, ()) = tokio::time::timeout(limit, both).await.unwrap();
        assert_eq!(
            lines,
            [
                "CONNECT example.org:443 HTTP/1.1",
                "GET http://example.com/mcp HTTP/1.1"
            ]
        );
    }

    #[test]
    fn requests_go_only_to_safe_addresses() {
        let http = |base: &str| guarded(base, ProxyChoice::default());
        let allows = |http: &GuardedHttp, url: &str| http.allows(&Url::parse(url).unwrap());
        let remote = http(REMOTE);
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

    /// An error of the server gets on without what we sent; an unknown client is noted.
    #[test]
    fn an_error_answer_quotes_no_secret() {
        let http = guarded(REMOTE, ProxyChoice::default());
        let request = |form: &'static str| {
            let request = http.client.post("https://example.com/token");
            let request = request.basic_auth("client", Some("fake-basic"));
            Form::of(&request.body(form).build().unwrap())
        };
        let exchange =
            request("grant_type=authorization_code&code=fake%2Fcode&code_verifier=fake-v");
        http.secrets.remember(exchange.secrets());
        let basic = exchange.basic.clone().unwrap();
        let answer = format!(
            r#"{{"error":"invalid_grant","error_description":"fake/code, fake-v, {basic}"}}"#
        );
        let clean = http.refusal(answer.as_bytes(), &exchange);
        assert_eq!(
            String::from_utf8(clean).unwrap(),
            r#"{"error":"invalid_grant","error_description":"***, ***, ***"}"#
        );
        assert!(!http.client_refused.load(Ordering::Relaxed));
        // JSON may write the same text in other ways.
        for quoted in [r"fake\/code", r"\u0066ake/code"] {
            let answer = format!(r#"{{"error":"x","more":[{{"{quoted}":"{quoted}"}}]}}"#);
            let clean = http.refusal(answer.as_bytes(), &exchange);
            let clean = String::from_utf8(clean).unwrap();
            assert_eq!(clean, r#"{"error":"x","more":[{"***":"***"}]}"#);
        }
        let by_number = request("grant_type=authorization_code&code=12345678");
        http.secrets.remember(by_number.secrets());
        let clean = http.refusal(br#"{"code":12345678,"status":400}"#, &by_number);
        assert_eq!(clean, br#"{"code":"***","status":400}"#);
        assert_eq!(http.refusal(b"<b>fake/code", &exchange), b"<b>***");

        let unknown = br#"{"error":"invalid_client"}"#;
        assert_eq!(http.refusal(unknown, &exchange), unknown);
        assert!(http.client_refused.load(Ordering::Relaxed));
        let refresh = request("grant_type=refresh_token&refresh_token=fake-refresh");
        let refused = br#"{"error":"invalid_grant"}"#;
        assert_eq!(http.refusal(unknown, &refresh), refused);
        // `rmcp` could not read this one, which would make a passing failure of it.
        let odd = br#"{"error":"invalid_grant","error_description":{"en":"over"}}"#;
        assert_eq!(http.refusal(odd, &refresh), refused);
        for code in REFRESH_REFUSED {
            let answer = format!(r#"{{"error":"{code}"}}"#).into_bytes();
            assert_eq!(http.refusal(&answer, &refresh), refused, "{code}");
            assert_eq!(http.refusal(&answer, &exchange), answer, "{code}");
        }
        for passing in ["server_error", "temporarily_unavailable"] {
            let answer = format!(r#"{{"error":"{passing}"}}"#).into_bytes();
            assert_eq!(http.refusal(&answer, &refresh), answer, "{passing}");
        }
        assert_eq!(http.refusal(b"<html>", &refresh), b"<html>");
        let received = received_secrets(br#"{"client_id":"c","client_secret":"fake-secret"}"#);
        assert_eq!(received, ["fake-secret"]);
    }

    /// Answers one request with `status` and a body of `chars` characters behind `start`.
    async fn answer_once(
        status: u16,
        start: &str,
        chars: usize,
    ) -> (Url, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let body = format!("{start}{}", " ".repeat(chars));
        let length = body.len();
        let answer = format!("HTTP/1.1 {status} X\r\nContent-Length: {length}\r\n\r\n{body}");
        let served = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0; 4096]).await;
            // The client may hang up before the end.
            let _ = stream.write_all(answer.as_bytes()).await;
        });
        (Url::parse(&url).unwrap(), served)
    }

    /// What passes is no refusal, whatever the body says, and a body that is too long hides no status.
    #[tokio::test]
    async fn the_status_counts_before_the_body() {
        const REFUSAL: &str = r#"{"error":"invalid_client"}"#;
        let secrets = Secrets::default();
        for (status, start, chars, cause, client_refused) in [
            (503, REFUSAL, 0, Some("HTTP 503: invalid_client"), false),
            (429, REFUSAL, 0, Some("HTTP 429: invalid_client"), false),
            (503, "", MAX_BODY + 1, Some("HTTP 503"), false),
            (400, "", MAX_BODY + 1, Some("HTTP 400"), false),
            (401, REFUSAL, 0, None, true),
        ] {
            let (url, served) = answer_once(status, start, chars).await;
            let proxy = Arc::new(ProxyChoice::default());
            let http = GuardedHttp::new(&url, secrets.clone(), &proxy).unwrap();
            let renewal = Renewal::default();
            let http = http.noting(&renewal);
            let form = b"grant_type=refresh_token&refresh_token=fake-refresh";
            let request = http::Request::post(url.as_str()).body(form.to_vec());
            let answer = http.send(request.unwrap()).await.unwrap();
            served.await.unwrap();
            let body: Value = serde_json::from_slice(answer.body()).unwrap();
            let said = body["error"].as_str().unwrap();
            let refused = http.client_refused.load(Ordering::Relaxed);
            assert_eq!(refused, client_refused, "{status}");
            match cause {
                Some(cause) => {
                    let failure = renewal.failed_refresh(said).for_screen("demo");
                    assert!(failure.contains(&format!("{cause}.")), "{failure}");
                }
                None => assert_eq!(said, INVALID_GRANT),
            }
        }
        // The metadata of a server that is out of order.
        let (url, served) = answer_once(503, "", MAX_BODY + 1).await;
        let http = guarded(url.as_str(), ProxyChoice::default());
        let request = http::Request::get(url.as_str()).body(Vec::new());
        let answer = http.send(request.unwrap()).await.unwrap();
        served.await.unwrap();
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(http.renewal.no_metadata().is_some());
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
