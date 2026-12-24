//! A server over HTTP: its headers, its sign-in ([`crate::oauth`]) and how it says that it wants one.

use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use http::header::AUTHORIZATION;
use http::{HeaderName, HeaderValue};
use naparnik_core::config::{EnvTemplate, McpTransport};
use rmcp::model::Tool;
use rmcp::service::{ClientInitializeError, ServiceError, ServiceExt as _};
use rmcp::transport::auth::AuthError;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransportConfig, StreamableHttpClientWorker, StreamableHttpError,
};
use rmcp::transport::{DynamicTransportError, StreamableHttpClientTransport, WorkerTransport};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::stream::Streams;
use super::{Conn, Live, McpServerState, Server, install_tls_provider};
use crate::launch::Problem;
use crate::lists::List;
use crate::oauth::{self, Address, Records, SignedInClient};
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
        let bare = of_transport(error).is_some_and(is_bare_401);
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

/// The error of the transport that ended the first request.
fn of_transport(error: &ClientInitializeError) -> Option<&DynamicTransportError> {
    match error {
        ClientInitializeError::LegacyFallbackFailed { fallback, .. } => of_transport(fallback),
        ClientInitializeError::TransportError { error, .. } => Some(error),
        _ => None,
    }
}

/// `error` and what it comes from.
fn chain(error: &DynamicTransportError) -> impl Iterator<Item = &(dyn Error + 'static)> {
    let first: &(dyn Error + 'static) = error.error.as_ref();
    std::iter::successors(Some(first), |&error| error.source())
}

fn is_bare_401(error: &DynamicTransportError) -> bool {
    let answer = chain(error).find_map(|error| match error.downcast_ref() {
        Some(StreamableHttpError::<reqwest::Error>::UnexpectedServerResponse(answer)) => {
            Some(answer)
        }
        _ => None,
    });
    // The rest is what the server wrote.
    answer.is_some_and(|answer| answer.starts_with(BARE_401))
}

/// The token could not be refreshed, which may pass: what `rmcp` says about it. (A refusal is a 401 or
/// [`AuthError::AuthorizationRequired`].)
fn not_renewed(error: &DynamicTransportError) -> Option<&str> {
    chain(error).find_map(|error| match error.downcast_ref() {
        Some(AuthError::TokenRefreshFailed(said)) => Some(said.as_str()),
        _ => None,
    })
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

    /// Connects to a server over HTTP and reads its tools; `over`: when the startup timeout is. Given up or
    /// failed, an attempt with a stored sign-in sends nothing more for its connection, but for the DELETE of
    /// its session. After the handshake the transport is not dropped with the attempt, it is closed a while
    /// later: hence a signal of its own.
    ///
    /// The DELETE is not sent if the attempt was given up while `notifications/initialized` was still being
    /// sent, or if the token for the DELETE comes later than 5 s after the attempt was given up: the session
    /// then stays on the server until it expires there. Without a stored sign-in `rmcp` may still send
    /// `notifications/cancelled` or the GET for up to 2 s, which is harmless: nothing there waits for a token.
    pub(super) async fn http(
        &self,
        url: &str,
        headers: &BTreeMap<String, EnvTemplate>,
        over: Instant,
    ) -> Result<(Live, List<Tool>), Problem> {
        let closed = CancellationToken::new();
        let unfinished = closed.clone().drop_guard();
        let live = self.connect_http(url, headers, closed).await?;
        let tools = self.read_tools(live.service.peer(), over).await?;
        // The connection is taken: from here on it ends as its transport does.
        let _ = unfinished.disarm();
        Ok((live, tools))
    }

    /// Connects with the stored sign-in, if there is one for this address. A connection with one ends with
    /// `closed`, which its transport cancels too.
    async fn connect_http(
        &self,
        url: &str,
        headers: &BTreeMap<String, EnvTemplate>,
        closed: CancellationToken,
    ) -> Result<Live, Problem> {
        let headers = self.expand_headers(headers)?;
        install_tls_provider();
        let streams = Streams::default();
        let mut config = StreamableHttpClientTransportConfig::with_uri(url).custom_headers(headers);
        config.retry_config = Arc::new(streams.clone());
        let client = self.client.clone();
        // Before the sign-in is read: a newer one written meanwhile counts as not tried.
        let mark = self.stored_mark();
        let signed_in = self.stored_sign_in(url).await?;
        let with_sign_in = signed_in.is_some();
        self.set_tried_sign_in(mark.filter(|_| with_sign_in));
        let served = match signed_in {
            Some(signed_in) => {
                let signed_in = signed_in.until(closed.clone());
                let worker = StreamableHttpClientWorker::new(signed_in, config);
                client
                    .serve(WorkerTransport::spawn_with_ct(worker, closed))
                    .await
            }
            None => {
                let http = oauth::mcp_client(&self.context.proxy)?;
                let transport = StreamableHttpClientTransport::with_client(http, config);
                client.serve(transport).await
            }
        };
        match served {
            Ok(service) => Ok(self.live(service, with_sign_in, streams)),
            Err(error) => {
                if let Some(said) = of_transport(&error).and_then(not_renewed) {
                    return Err(self.renewal_failed(said));
                }
                let refusal = Refusal::at_start(&error);
                let error = format!("{}: {}", text::CONNECT_FAILED, self.said(&error));
                Err(self.refused(refusal, error).await)
            }
        }
    }

    /// Why the tools could not be listed.
    pub(crate) async fn not_listed(&self, error: &ServiceError) -> Problem {
        if let Some(problem) = self.not_renewed(error) {
            return problem;
        }
        let refusal = Refusal::later(error);
        let error = format!("{}: {}", text::LIST_FAILED, self.said(error));
        self.refused(refusal, error).await
    }

    /// Why there is no list if the server has refused it with `error`, with the sign-in if one can help.
    /// Nothing else is over when the connection was made without one: a server may let anybody use its tools
    /// and not its lists.
    pub(crate) async fn why_list_refused(&self, error: &ServiceError) -> Option<String> {
        let refusal = Refusal::later(error)?;
        Some(match self.sign_in_helps(&refusal).await {
            Ok(()) => text::list_wants_sign_in(self.name()),
            Err(why) => why,
        })
    }

    /// The refresh failed of which `rmcp` has `said` so.
    fn renewal_failed(&self, said: &str) -> Problem {
        Problem::not_renewed(self.name(), &self.renewal.failed_refresh(said))
    }

    /// `error` of a request that was not sent, because the sign-in could not be renewed for now.
    pub(crate) fn not_renewed(&self, error: &ServiceError) -> Option<Problem> {
        let ServiceError::TransportSend(error) = error else {
            return None;
        };
        not_renewed(error).map(|said| self.renewal_failed(said))
    }

    /// `problem`, that the sign-in could not be renewed for now, for a call: `(model, screen)`.
    pub(super) fn not_renewed_texts(&self, problem: Problem) -> (String, String) {
        let screen = format!("{} {}: {}", text::SERVER, self.name(), problem.screen);
        (problem.model, screen)
    }

    /// Why a call could not be made that ended with `error`, if the reason is the sign-in, which could not
    /// be renewed for now. The connection stays, and the next call tries once more.
    pub(crate) fn why_not_renewed(&self, error: &ServiceError) -> Option<(String, String)> {
        let problem = self.not_renewed(error)?;
        Some(self.not_renewed_texts(problem))
    }

    /// No connection for now, because the sign-in could not be checked or renewed: the next call or `/mcp`
    /// connects, once each. A server that has not been connected yet has offered nothing to call, so the new
    /// state names `/mcp`; it in words.
    pub(super) fn connect_later(&self, conn: &mut Conn, problem: &Problem) -> String {
        *conn = Conn::Due { signed_in: true };
        let why = text::connect_again(&self.clean(&problem.screen));
        self.set_state(McpServerState::Failed(why.clone()));
        why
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
        if records.mark(&address).is_some() {
            return Ok(());
        }
        let proxy = &self.context.proxy;
        match oauth::is_offered(&address, challenge, &self.secrets, proxy).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(text::NOT_LET_IN_NO_OAUTH.to_owned()),
            Err(why) => Err(format!("{}: {why}", text::NOT_LET_IN_UNKNOWN)),
        }
    }

    async fn stored_sign_in(&self, url: &str) -> Result<Option<SignedInClient>, Problem> {
        let (Some(records), Ok(address), false) =
            (&self.context.records, Address::of(url), self.has_own_key())
        else {
            return Ok(None);
        };
        let (secrets, proxy) = (&self.secrets, &self.context.proxy);
        let signed_in = oauth::signed_in(&address, records, secrets, proxy, &self.renewal).await;
        signed_in.map_err(|why| match self.renewal.no_metadata() {
            Some(failure) => Problem::not_renewed(self.name(), &failure),
            None => why.into(),
        })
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
        let proxy = &self.context.proxy;
        let end = oauth::sign_in(address, id, records, &self.secrets, proxy, opened).await;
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

    fn set_tried_sign_in(&self, mark: Option<String>) {
        *self
            .sign_in_tried
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = mark;
    }

    /// It waits for a sign-in. Until there is one, nothing of what it said before is offered: neither to
    /// the model nor to the user.
    pub(crate) fn wants_sign_in(&self) -> bool {
        matches!(self.state(), McpServerState::NeedsSignIn(_))
    }

    /// The server waits for a sign-in, and there is one it has not refused: of another `naparnik` or of
    /// `naparnik mcp login`, or one that could not be used while the server did not publish its metadata.
    pub(super) fn has_new_sign_in(&self) -> bool {
        if !self.wants_sign_in() {
            return false;
        }
        let stored = self.stored_mark();
        let tried = self
            .sign_in_tried
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        stored.is_some() && stored != *tried
    }

    /// Whether the sign-in of `conn` was removed meanwhile, by another `naparnik` or `naparnik mcp logout`;
    /// the server is disconnected then and waits for a sign-in. One that was replaced is not removed.
    pub(super) fn signed_out_elsewhere(&self, conn: &mut Conn) -> bool {
        let with_sign_in = match conn {
            Conn::Live(live) => live.signed_in,
            Conn::Due { signed_in } => *signed_in,
            _ => false,
        };
        if !with_sign_in {
            return false;
        }
        let (Some(records), Some(address)) = (self.records(), self.sign_in_address()) else {
            return false;
        };
        let gone = records.has_none(&address);
        if gone {
            self.sign_in_needed(conn);
        }
        gone
    }

    /// A new connection is to be made, with the stored sign-in or without; the connection before it. Nothing
    /// here waits, so whoever gives up the connection that follows leaves this state.
    pub(super) fn connection_due(&self, conn: &mut Conn, signed_in: bool) -> Conn {
        self.set_state(McpServerState::Disconnected);
        self.restarts.store(0, Ordering::Relaxed);
        std::mem::replace(conn, Conn::Due { signed_in })
    }

    /// The live connection has lost its stream of events for good ([`super::stream`]): a new one is due. It
    /// is no restart that counts, the server may have been out of reach for a while. The calls under way on
    /// the old connection may still end.
    pub(super) fn stream_lost(&self, conn: &mut Conn) {
        let signed_in = matches!(&*conn, Conn::Live(live) if live.signed_in);
        if let Conn::Live(live) = self.connection_due(conn, signed_in) {
            let calls_end = tokio::time::sleep(self.config.tool_timeout);
            tokio::spawn(async move {
                calls_end.await;
                live.stop().await;
            });
        }
    }

    /// Connects now if the next call would without a crash: after a sign-in made elsewhere, when the
    /// connection after a sign-in was given up or failed, or when the stream of events is lost. Disconnects
    /// after a logout made elsewhere.
    pub(crate) async fn pick_up(self: &Arc<Self>) {
        if !matches!(self.config.transport, McpTransport::Http { .. }) {
            // Only a call restarts it: a restart that holds its connection is not waited for.
            return;
        }
        let mut conn = self.conn.lock().await;
        if self.signed_out_elsewhere(&mut conn) {
            return;
        }
        match &*conn {
            Conn::Due { .. } => {}
            Conn::Live(live) if live.streams.are_lost() => self.stream_lost(&mut conn),
            Conn::Idle if self.has_new_sign_in() => drop(self.connection_due(&mut conn, true)),
            _ => return,
        }
        // The state says how it ended.
        let _ = self.start_on(conn).await;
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

    /// [`Self::lost_sign_in`] after a refused list of resources, templates or prompts, but only if the
    /// connection was made with a sign-in: there is none to lose otherwise, and the tools work without it.
    pub(crate) async fn list_refused(&self, error: &ServiceError, connection: usize) {
        let signed_in = matches!(
            &*self.conn.lock().await,
            Conn::Live(live) if live.id == connection && live.signed_in
        );
        if signed_in {
            self.lost_sign_in(error, connection).await;
        }
    }

    /// Connects again after a sign-in; the warnings about its tools. Given up at any point, it leaves
    /// the server disconnected, and the next call or `/mcp` connects.
    pub(crate) async fn reconnect(self: &Arc<Self>) -> Result<Vec<String>, String> {
        let mut conn = self.conn.lock().await;
        if matches!(*conn, Conn::Stopped) {
            return Err(text::KILLED.to_owned());
        }
        if let Conn::Live(live) = self.connection_due(&mut conn, true) {
            live.stop().await;
        }
        self.start_on(conn).await
    }

    /// A logout that finds no stored sign-in: `true` if this session still had one and is disconnected now.
    pub(crate) async fn drop_removed_sign_in(&self) -> bool {
        let mut conn = self.conn.lock().await;
        self.signed_out_elsewhere(&mut conn)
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

#[cfg(test)]
mod tests {
    use std::any::TypeId;
    use std::time::Duration;

    use naparnik_core::config::{FilePins, McpServerConfig, McpServerName, McpServers, McpSource};
    use naparnik_core::sandbox::CommandSandbox;
    use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript, browse};

    use super::*;
    use crate::{McpManager, McpStartOptions};

    fn refused() -> ServiceError {
        let answer =
            StreamableHttpError::<reqwest::Error>::UnexpectedServerResponse(BARE_401.into());
        let error = DynamicTransportError::from_parts("http", TypeId::of::<()>(), Box::new(answer));
        ServiceError::TransportSend(error)
    }

    /// The server at `url`, and what a sign-in goes through.
    fn manager(url: &str, sign_ins: std::path::PathBuf) -> McpManager {
        let name = McpServerName::try_from("demo".to_owned()).unwrap();
        let config = McpServerConfig {
            name: name.clone(),
            source: McpSource::User,
            transport: McpTransport::Http {
                url: url.to_owned(),
                headers: BTreeMap::new(),
                oauth_client_id: None,
            },
            enabled: true,
            startup_timeout: Duration::from_secs(30),
            tool_timeout: Duration::from_secs(30),
            tools_allow: None,
            tools_deny: Vec::new(),
        };
        let options = McpStartOptions {
            project_root: std::env::temp_dir(),
            project_trusted: false,
            trust_changed: false,
            env: Arc::new(HashMap::<String, String>::new()),
            trusted_files: FilePins::new(),
            sandbox: Arc::new(CommandSandbox::off()),
            hidden_env: Vec::new(),
            proxy: Arc::default(),
            renewals: crate::Renewals::default(),
        };
        McpManager::prepare(&McpServers::from([(name, config)]), options, Some(sign_ins))
    }

    /// The refusal of a call that comes late, when the user has signed in again meanwhile, closes only
    /// the connection the call was made on.
    #[tokio::test]
    async fn a_late_refusal_leaves_the_connection_after_it() {
        let tmp = tempfile::tempdir().unwrap();
        let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
        let manager = manager(&site.url, tmp.path().join("mcp-auth"));
        let sign_in = async || {
            let opened = |address: &str| {
                let address = address.to_owned();
                drop(tokio::spawn(async move { browse(&address).await }));
            };
            let end = manager.sign_in("demo", opened, std::future::pending());
            end.await.unwrap().connected.unwrap();
            manager.servers[0].peer().await.unwrap().1
        };
        let (before, now) = (sign_in().await, sign_in().await);
        assert_ne!(before, now);
        let server = &manager.servers[0];
        assert!(server.lost_sign_in(&refused(), before).await);
        assert_eq!(server.state(), McpServerState::Running);
        assert_eq!(server.peer().await.unwrap().1, now);
        assert!(server.lost_sign_in(&refused(), now).await);
        assert!(matches!(server.state(), McpServerState::NeedsSignIn(_)));
    }

    /// The library has given up the stream of events: the next call or `/mcp` connects anew, as often as
    /// it takes, and a call under way on the old connection still ends.
    #[tokio::test]
    async fn a_connection_that_has_lost_its_stream_is_made_again() {
        let tmp = tempfile::tempdir().unwrap();
        let site = naparnik_testkit::mcp::McpHttpServer::start().await.unwrap();
        let mut manager = manager(&site.url, tmp.path().join("mcp-auth"));
        manager.start_servers().await;
        let server = &manager.servers[0];
        let lose = async || match &*server.conn.lock().await {
            Conn::Live(live) => live.streams.lose(),
            _ => panic!("{:?}", server.state()),
        };
        let (old, mut last) = server.peer().await.unwrap();
        let slow = rmcp::model::CallToolRequestParams::new("slow")
            .with_arguments(rmcp::object!({"seconds": 1}));
        let slow = tokio::spawn(async move { old.call_tool(slow).await });
        while !site.log.lines().contains(&"call slow".to_owned()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        for by_call in [true, false, true, true, true] {
            lose().await;
            if !by_call {
                server.pick_up().await;
                assert_eq!(server.state(), McpServerState::Running);
            }
            let (_, now) = server.peer().await.unwrap();
            assert_ne!(now, last);
            assert_eq!(server.peer().await.unwrap().1, now, "one new connection");
            assert_eq!(server.state(), McpServerState::Running);
            last = now;
        }
        assert!(slow.await.unwrap().is_ok());

        // Out of reach: no attempt is the last one.
        drop(site);
        lose().await;
        for _ in 0..5 {
            assert!(server.peer().await.is_err());
            assert!(matches!(server.state(), McpServerState::Failed(_)));
            assert!(matches!(
                &*server.conn.lock().await,
                Conn::Due { signed_in: false }
            ));
        }
    }
}
