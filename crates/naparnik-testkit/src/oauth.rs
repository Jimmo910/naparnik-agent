//! A scripted MCP server that wants a sign-in, with its authorization server at the same origin:
//! [`OAuthMcpServer`], and [`browse`], the browser of a user who agrees at once.
//!
//! `/mcp` is [`ScriptedMcpServer`] behind a bearer token: 401 with a challenge without the valid one.
//! The tokens are `fake-access-<n>` and `fake-refresh-<n>`; a refresh token is good once and only for the
//! client it was given to. Every registration makes a new client `fake-client-<n>`. The log has
//! `register`, `authorize <client>`, `token <grant>`, `token given up`, `mcp <Authorization header or none>` and the lines
//! of the scripted server.

use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use url::Url;

use crate::mcp::{McpLog, McpScript, ScriptedMcpServer};

type Answer = Response<BoxBody<Bytes, Infallible>>;
type Mcp = StreamableHttpService<ScriptedMcpServer, LocalSessionManager>;

/// How the server behaves; may be changed while it runs ([`OAuthMcpServer::script`]).
#[derive(Debug, Clone)]
pub struct OAuthScript {
    /// What the addresses of the OAuth metadata answer.
    pub metadata: Metadata,
    /// Registers clients.
    pub registration: Registration,
    /// The user says no.
    pub refuse: bool,
    /// `expires_in` of the tokens, in seconds.
    pub expires_in: u64,
    /// Another token endpoint than its own.
    pub token_endpoint: Option<String>,
    /// No tokens; the error quotes everything that was sent.
    pub quoting: bool,
    /// The token endpoint does not answer until this changes.
    pub tokens_wait: bool,
    /// What the token endpoint does with a refresh; the refresh token stays good.
    pub refresh: Refresh,
    /// The access token is over at the request with this method of the protocol (`tools/list`) that comes
    /// after so many others with it; once.
    pub over_at: Option<(&'static str, usize)>,
    /// Only requests with these methods need a token; none named: every request does.
    pub protected: &'static [&'static str],
    /// How long `/mcp` takes before it looks at the token.
    pub latency: Duration,
    /// What `/mcp` does with a request, whoever asks.
    pub answers: Answers,
    /// What a 401 of `/mcp` says about the way to sign in.
    pub challenge: Challenge,
    /// The tools behind `/mcp`, for the connections made from now on.
    pub tools: McpScript,
}

/// The OAuth metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metadata {
    Published,
    /// 404.
    Missing,
    /// 503.
    Failing,
    /// 503 with a page of two megabytes.
    FailingAtLength,
    /// The connection is closed without an answer.
    Dropped,
    /// No answer until this changes.
    Stalled,
}

/// Whether the server registers clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registration {
    None,
    Public,
    /// They get a secret and have to show it for a token.
    WithSecret,
}

/// How a refresh ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    Normally,
    /// With this status and OAuth error.
    Fails(u16, &'static str),
    /// The connection is closed without an answer.
    Dropped,
}

/// How `/mcp` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answers {
    Normally,
    /// Not until this changes.
    Stalled,
    /// 401 as always, but who has the valid token waits until this changes.
    OnlyRefusals,
    /// With a redirect (307) to this address.
    MovedTo(String),
    /// With this status and body.
    Broken(u16, String),
}

/// The `WWW-Authenticate` header of a 401.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Challenge {
    /// It names the metadata.
    Full,
    /// `Bearer` alone.
    Plain,
    /// There is none.
    Missing,
}

impl Default for OAuthScript {
    fn default() -> Self {
        Self {
            metadata: Metadata::Published,
            registration: Registration::Public,
            refuse: false,
            expires_in: 3600,
            token_endpoint: None,
            quoting: false,
            tokens_wait: false,
            refresh: Refresh::Normally,
            over_at: None,
            protected: &[],
            latency: Duration::ZERO,
            answers: Answers::Normally,
            challenge: Challenge::Full,
            tools: McpScript::default(),
        }
    }
}

#[derive(Default)]
struct State {
    script: OAuthScript,
    issued: usize,
    registered: usize,
    /// The clients the server knows, with their secrets.
    clients: Vec<(String, Option<String>)>,
    /// The one access token that works.
    access: Option<String>,
    /// The one refresh token that works, with its client.
    refresh: Option<(String, String)>,
    /// The code that was given out, with the redirect address it is for.
    code: Option<(String, String)>,
    /// Every code, verifier, token and client secret there was.
    secrets: Vec<String>,
}

impl State {
    /// Whether `form` is of a client that is known. A client of the settings (no `fake-client-`) is.
    fn knows(&self, form: &[(String, String)]) -> bool {
        let id = field(form, "client_id");
        let secret = field(form, "client_secret");
        let known = self.clients.iter().find(|(known, _)| *known == id);
        known.map_or(!id.starts_with("fake-client-"), |(_, own)| {
            own.as_ref().is_none_or(|own| *own == secret)
        })
    }

    /// A request with the method `asked` has come ([`OAuthScript::over_at`]).
    fn asked(&mut self, asked: &Value) {
        let Some((method, before)) = self.script.over_at else {
            return;
        };
        if asked != method {
            return;
        }
        self.script.over_at = before.checked_sub(1).map(|before| (method, before));
        if before == 0 {
            self.access = None;
        }
    }
}

/// Logs a request for a token that the client gives up while it waits; `None`: it waits no longer.
struct GivenUp<'a>(Option<&'a McpLog>);

impl Drop for GivenUp<'_> {
    fn drop(&mut self) {
        if let Some(log) = self.0 {
            log.push("token given up");
        }
    }
}

struct Site {
    origin: String,
    state: Mutex<State>,
    log: McpLog,
}

/// The server on `127.0.0.1`, on the current tokio runtime. Stops when dropped.
pub struct OAuthMcpServer {
    /// `http://127.0.0.1:<port>/mcp`.
    pub url: String,
    pub log: McpLog,
    site: Arc<Site>,
    task: tokio::task::JoinHandle<()>,
}

impl OAuthMcpServer {
    pub async fn start(script: OAuthScript) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        let url = format!("{origin}/mcp");
        let log = McpLog::Memory(Arc::default());
        let state = State {
            script,
            ..State::default()
        };
        let site = Arc::new(Site {
            origin,
            state: Mutex::new(state),
            log: log.clone(),
        });
        let behind = Arc::clone(&site);
        let mcp: Mcp = StreamableHttpService::new(
            move || {
                let tools = behind.state().script.tools.clone();
                Ok(ScriptedMcpServer::with_script(behind.log.clone(), tools))
            },
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        );
        let served = Arc::clone(&site);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (site, mcp) = (Arc::clone(&served), mcp.clone());
                let service = hyper::service::service_fn(move |request| {
                    let (site, mcp) = (Arc::clone(&site), mcp.clone());
                    async move { site.answer(request, mcp).await }
                });
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Ok(Self {
            url,
            log,
            site,
            task,
        })
    }

    /// Changes the behaviour from now on.
    pub fn script(&self, change: impl FnOnce(&mut OAuthScript)) {
        change(&mut self.site.state().script);
    }

    /// The access token no longer works; the refresh token does.
    pub fn expire_access(&self) {
        self.site.state().access = None;
    }

    /// Neither token works any more.
    pub fn revoke(&self) {
        let mut state = self.site.state();
        state.access = None;
        state.refresh = None;
    }

    /// The registered clients are unknown from now on, as after a restart of a server that keeps them in
    /// its memory.
    pub fn forget_clients(&self) {
        self.site.state().clients.clear();
    }

    /// Every code, verifier, token and client secret there was so far.
    pub fn secrets(&self) -> Vec<String> {
        self.site.state().secrets.clone()
    }
}

impl Drop for OAuthMcpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn answer(status: u16, headers: &[(&str, &str)], body: String) -> Answer {
    let mut response = Response::builder().status(status);
    for (name, value) in headers {
        response = response.header(*name, *value);
    }
    response
        .body(Full::new(Bytes::from(body)).boxed())
        .unwrap_or_default()
}

fn json_answer(status: u16, body: &Value) -> Answer {
    answer(
        status,
        &[("content-type", "application/json")],
        body.to_string(),
    )
}

fn redirect(status: u16, location: &str) -> Answer {
    answer(status, &[("location", location)], String::new())
}

fn field(form: &[(String, String)], name: &str) -> String {
    let found = form.iter().find(|(key, _)| key == name);
    found.map(|(_, value)| value.clone()).unwrap_or_default()
}

fn fields(query: &[u8]) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query).into_owned().collect()
}

async fn body_of(request: Request<Incoming>) -> Bytes {
    let body = request.into_body().collect().await;
    body.map(|body| body.to_bytes()).unwrap_or_default()
}

impl Site {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An error closes the connection.
    async fn answer(&self, request: Request<Incoming>, mcp: Mcp) -> std::io::Result<Answer> {
        let path = request.uri().path().to_owned();
        let published = path.starts_with("/.well-known/");
        while published && self.state().script.metadata == Metadata::Stalled {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let metadata = self.state().script.metadata;
        if published && metadata == Metadata::Dropped {
            return Err(std::io::ErrorKind::ConnectionAborted.into());
        }
        Ok(match (request.method(), path.as_str()) {
            (_, "/mcp") => {
                let answer = self.mcp(request, mcp).await;
                return answer.map_err(|never| match never {});
            }
            _ if published && metadata != Metadata::Published => {
                let (status, chars) = match metadata {
                    Metadata::Failing => (503, 0),
                    Metadata::FailingAtLength => (503, 2_000_000),
                    _ => (404, 0),
                };
                answer(status, &[], " ".repeat(chars))
            }
            (&Method::GET, "/.well-known/oauth-protected-resource/mcp") => json_answer(
                200,
                &json!({
                    "resource": format!("{}/mcp", self.origin),
                    "authorization_servers": [self.origin],
                }),
            ),
            (&Method::GET, "/.well-known/oauth-authorization-server") => {
                json_answer(200, &self.metadata())
            }
            (&Method::GET, "/authorize") => self.authorize(&fields(
                request.uri().query().unwrap_or_default().as_bytes(),
            )),
            (&Method::POST, "/register") => self.register(&body_of(request).await),
            (&Method::POST, "/token") => {
                let form = fields(&body_of(request).await);
                let refresh = self.state().script.refresh;
                let refreshes = field(&form, "grant_type") == "refresh_token";
                match refresh {
                    Refresh::Fails(status, error) if refreshes => {
                        self.log.push("token refresh_token");
                        let why = "try\nagain \u{1b}[31mlater";
                        let body = json!({"error": error, "error_description": why});
                        json_answer(status, &body)
                    }
                    Refresh::Dropped if refreshes => {
                        self.log.push("token refresh_token");
                        return Err(std::io::ErrorKind::ConnectionAborted.into());
                    }
                    _ => self.token(&form).await,
                }
            }
            _ => answer(404, &[], String::new()),
        })
    }

    fn metadata(&self) -> Value {
        let script = self.state().script.clone();
        let own = |path: &str| format!("{}{path}", self.origin);
        let mut metadata = json!({
            "issuer": self.origin,
            "authorization_endpoint": own("/authorize"),
            "token_endpoint": script.token_endpoint.unwrap_or_else(|| own("/token")),
            "response_types_supported": ["code"],
            "code_challenge_methods_supported": ["S256"],
        });
        if script.registration != Registration::None {
            metadata["registration_endpoint"] = json!(own("/register"));
        }
        if script.registration == Registration::WithSecret {
            metadata["token_endpoint_auth_methods_supported"] = json!(["client_secret_post"]);
        }
        metadata
    }

    /// The 401 of `/mcp`.
    fn unauthorized(&self, challenge: Challenge) -> Answer {
        let full = format!(
            "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
            self.origin
        );
        let header = match challenge {
            Challenge::Full => vec![("www-authenticate", full.as_str())],
            Challenge::Plain => vec![("www-authenticate", "Bearer")],
            Challenge::Missing => Vec::new(),
        };
        answer(401, &header, String::new())
    }

    async fn mcp(&self, request: Request<Incoming>, mcp: Mcp) -> Result<Answer, Infallible> {
        let given = request.headers().get("authorization");
        let given = given.map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        self.log
            .push(&format!("mcp {}", given.as_deref().unwrap_or("none")));
        while self.state().script.answers == Answers::Stalled {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (parts, body) = request.into_parts();
        let body = body.collect().await.map(|body| body.to_bytes());
        let body = body.unwrap_or_default();
        let asked: Value = serde_json::from_slice(&body).unwrap_or_default();
        let method = &asked["method"];
        let latency = self.state().script.latency;
        tokio::time::sleep(latency).await;
        let (script, wanted) = {
            let mut state = self.state();
            state.asked(method);
            let wanted = state.access.as_ref().map(|token| format!("Bearer {token}"));
            (state.script.clone(), wanted)
        };
        match script.answers {
            Answers::MovedTo(location) => return Ok(redirect(307, &location)),
            Answers::Broken(status, body) => {
                return Ok(answer(status, &[("content-type", "text/plain")], body));
            }
            Answers::Normally | Answers::Stalled | Answers::OnlyRefusals => {}
        }
        let open = !script.protected.is_empty() && !script.protected.iter().any(|m| method == m);
        if !open && (given.is_none() || given != wanted) {
            return Ok(self.unauthorized(script.challenge));
        }
        while self.state().script.answers == Answers::OnlyRefusals {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let request = Request::from_parts(parts, Full::new(body));
        hyper::service::Service::call(&TowerToHyperService::new(mcp), request).await
    }

    fn register(&self, body: &[u8]) -> Answer {
        self.log.push("register");
        let asked: Value = serde_json::from_slice(body).unwrap_or_default();
        let mut state = self.state();
        state.registered += 1;
        let number = state.registered;
        let id = format!("fake-client-{number}");
        let mut client = json!({"client_id": id, "redirect_uris": asked["redirect_uris"]});
        let with_secret = state.script.registration == Registration::WithSecret;
        let secret = with_secret.then(|| format!("fake-secret-{number}"));
        if let Some(secret) = &secret {
            client["client_secret"] = json!(secret);
            state.secrets.push(secret.clone());
        }
        state.clients.push((id, secret));
        json_answer(201, &client)
    }

    fn authorize(&self, query: &[(String, String)]) -> Answer {
        self.log
            .push(&format!("authorize {}", field(query, "client_id")));
        let back = field(query, "redirect_uri");
        let Ok(mut url) = Url::parse(&back) else {
            return answer(400, &[], String::new());
        };
        if field(query, "code_challenge_method") != "S256" || field(query, "resource").is_empty() {
            return answer(400, &[], String::new());
        }
        let mut state = self.state();
        let mut pairs = url.query_pairs_mut();
        if state.script.refuse {
            pairs.append_pair("error", "access_denied");
            pairs.append_pair("error_description", "the user said \u{1b}[31mno");
        } else {
            state.issued += 1;
            let code = format!("fake-code-{}", state.issued);
            pairs.append_pair("code", &code);
            state.secrets.push(code.clone());
            state.code = Some((code, back));
        }
        pairs.append_pair("state", &field(query, "state"));
        drop(pairs);
        redirect(302, url.as_str())
    }

    async fn token(&self, form: &[(String, String)]) -> Answer {
        let grant = field(form, "grant_type");
        self.log.push(&format!("token {grant}"));
        let mut given_up = GivenUp(Some(&self.log));
        while self.state().script.tokens_wait {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        given_up.0 = None;
        let mut state = self.state();
        let (client, verifier) = (field(form, "client_id"), field(form, "code_verifier"));
        if !verifier.is_empty() {
            state.secrets.push(verifier.clone());
        }
        if state.script.quoting {
            let quoted: Vec<&str> = form.iter().map(|(_, value)| value.as_str()).collect();
            let quoted = quoted.join(" ");
            let error = json!({"error": "invalid_grant", "error_description": quoted});
            return json_answer(400, &error);
        }
        if !state.knows(form) {
            return json_answer(401, &json!({"error": "invalid_client"}));
        }
        let good = match grant.as_str() {
            "authorization_code" => {
                let given = (field(form, "code"), field(form, "redirect_uri"));
                !verifier.is_empty() && state.code.take() == Some(given)
            }
            "refresh_token" => {
                state.refresh == Some((field(form, "refresh_token"), client.clone()))
            }
            _ => false,
        };
        if !good {
            return json_answer(400, &json!({"error": "invalid_grant"}));
        }
        state.issued += 1;
        let access = format!("fake-access-{}", state.issued);
        let refresh = format!("fake-refresh-{}", state.issued);
        state.secrets.extend([access.clone(), refresh.clone()]);
        state.access = Some(access.clone());
        state.refresh = Some((refresh.clone(), client));
        json_answer(
            200,
            &json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": state.script.expires_in,
                "refresh_token": refresh,
                "id_token": "fake-id-token",
            }),
        )
    }
}

/// GETs `address`; the status line with the headers, and the body.
pub async fn get(address: &str) -> std::io::Result<String> {
    let url = Url::parse(address).map_err(std::io::Error::other)?;
    let host = format!(
        "{}:{}",
        url.host_str().unwrap_or_default(),
        url.port_or_known_default().unwrap_or(80)
    );
    let mut stream = TcpStream::connect(&host).await?;
    let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
    let request = format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await?;
    Ok(String::from_utf8_lossy(&answer).into_owned())
}

/// Where the authorization server at `address` sends the browser: the user has answered.
pub async fn answer_of_the_user(address: &str) -> std::io::Result<String> {
    let page = get(address).await?;
    let location = page.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("location")
            .then(|| value.trim().to_owned())
    });
    location.ok_or_else(|| std::io::Error::other(page))
}

/// The whole part of the browser: opens `address`, lets the user answer and goes where it is sent; the
/// page it gets there.
pub async fn browse(address: &str) -> std::io::Result<String> {
    get(&answer_of_the_user(address).await?).await
}
