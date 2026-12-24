//! A scripted MCP server that wants a sign-in, with its authorization server at the same origin:
//! [`OAuthMcpServer`], and [`browse`], the browser of a user who agrees at once.
//!
//! `/mcp` is [`ScriptedMcpServer`] behind a bearer token: 401 with a challenge without the valid one.
//! The tokens are `fake-access-<n>` and `fake-refresh-<n>`; a refresh token is good once. The log has
//! `register`, `authorize`, `token <grant>`, `mcp <Authorization header or none>` and the lines of the
//! scripted server.

use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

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

use crate::mcp::{McpLog, ScriptedMcpServer};

type Answer = Response<BoxBody<Bytes, Infallible>>;
type Mcp = StreamableHttpService<ScriptedMcpServer, LocalSessionManager>;

/// How the server behaves; may be changed while it runs ([`OAuthMcpServer::script`]).
#[derive(Debug, Clone)]
pub struct OAuthScript {
    /// Publishes the OAuth metadata.
    pub metadata: bool,
    /// Registers clients.
    pub registration: bool,
    /// The user says no.
    pub refuse: bool,
    /// `expires_in` of the tokens, in seconds.
    pub expires_in: u64,
    /// `/mcp` answers with a redirect (307) to this address.
    pub moved_to: Option<String>,
    /// Another token endpoint than its own.
    pub token_endpoint: Option<String>,
}

impl Default for OAuthScript {
    fn default() -> Self {
        Self {
            metadata: true,
            registration: true,
            refuse: false,
            expires_in: 3600,
            moved_to: None,
            token_endpoint: None,
        }
    }
}

#[derive(Default)]
struct State {
    script: OAuthScript,
    issued: usize,
    /// The one access token that works.
    access: Option<String>,
    /// The one refresh token that works.
    refresh: Option<String>,
    /// The code that was given out, with the redirect address it is for.
    code: Option<(String, String)>,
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
        let tools_log = log.clone();
        let mcp: Mcp = StreamableHttpService::new(
            move || Ok(ScriptedMcpServer::new(tools_log.clone())),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        );
        let state = State {
            script,
            ..State::default()
        };
        let site = Arc::new(Site {
            origin,
            state: Mutex::new(state),
            log: log.clone(),
        });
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

    async fn answer(&self, request: Request<Incoming>, mcp: Mcp) -> Result<Answer, Infallible> {
        let path = request.uri().path().to_owned();
        let metadata = self.state().script.metadata;
        Ok(match (request.method(), path.as_str()) {
            (_, "/mcp") => return self.mcp(request, mcp).await,
            (&Method::GET, "/.well-known/oauth-protected-resource/mcp") if metadata => json_answer(
                200,
                &json!({
                    "resource": format!("{}/mcp", self.origin),
                    "authorization_servers": [self.origin],
                }),
            ),
            (&Method::GET, "/.well-known/oauth-authorization-server") if metadata => {
                json_answer(200, &self.metadata())
            }
            (&Method::GET, "/authorize") => self.authorize(&fields(
                request.uri().query().unwrap_or_default().as_bytes(),
            )),
            (&Method::POST, "/register") => self.register(&body_of(request).await),
            (&Method::POST, "/token") => self.token(&fields(&body_of(request).await)),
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
        if script.registration {
            metadata["registration_endpoint"] = json!(own("/register"));
        }
        metadata
    }

    async fn mcp(&self, request: Request<Incoming>, mcp: Mcp) -> Result<Answer, Infallible> {
        let given = request.headers().get("authorization");
        let given = given.map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        self.log
            .push(&format!("mcp {}", given.as_deref().unwrap_or("none")));
        let (moved_to, wanted) = {
            let state = self.state();
            let wanted = state.access.as_ref().map(|token| format!("Bearer {token}"));
            (state.script.moved_to.clone(), wanted)
        };
        if let Some(location) = moved_to {
            return Ok(redirect(307, &location));
        }
        if given.is_none() || given != wanted {
            let challenge = format!(
                "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
                self.origin
            );
            return Ok(answer(
                401,
                &[("www-authenticate", &challenge)],
                String::new(),
            ));
        }
        hyper::service::Service::call(&TowerToHyperService::new(mcp), request).await
    }

    fn register(&self, body: &[u8]) -> Answer {
        self.log.push("register");
        let asked: Value = serde_json::from_slice(body).unwrap_or_default();
        json_answer(
            201,
            &json!({"client_id": "fake-client", "redirect_uris": asked["redirect_uris"]}),
        )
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
            state.code = Some((code, back));
        }
        pairs.append_pair("state", &field(query, "state"));
        drop(pairs);
        redirect(302, url.as_str())
    }

    fn token(&self, form: &[(String, String)]) -> Answer {
        let grant = field(form, "grant_type");
        self.log.push(&format!("token {grant}"));
        let mut state = self.state();
        let good = match grant.as_str() {
            "authorization_code" => {
                let given = (field(form, "code"), field(form, "redirect_uri"));
                !field(form, "code_verifier").is_empty() && state.code.take() == Some(given)
            }
            "refresh_token" => state.refresh == Some(field(form, "refresh_token")),
            _ => false,
        };
        if !good {
            return json_answer(400, &json!({"error": "invalid_grant"}));
        }
        state.issued += 1;
        let access = format!("fake-access-{}", state.issued);
        let refresh = format!("fake-refresh-{}", state.issued);
        state.access = Some(access.clone());
        state.refresh = Some(refresh.clone());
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
