//! The requests to a server with the stored sign-in. `rmcp` has such a client too, but each of its requests
//! that is refused gets a new token, also when another one has got it meanwhile. Many authorization servers
//! let only the newest token in, so several requests at once would take the tokens from each other, and a
//! good sign-in would look refused.
//!
//! The token is asked for on a task of its own. The authorization server may have used the refresh token up
//! by the time a request is given up: the answer with the next one has to be stored all the same.

use std::collections::HashMap;
use std::sync::Arc;

use http::{HeaderName, HeaderValue};
use reqwest::Client;
use rmcp::model::ClientJsonRpcMessage;
use rmcp::transport::AuthorizationManager;
use rmcp::transport::auth::AuthError;
use rmcp::transport::common::client_side_sse::BoxedSseResponse;
use rmcp::transport::streamable_http_client::{
    StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
    StreamableHttpResponseLimits,
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use super::Address;
use super::renewal::{Renewal, Step};
use super::store::Records;

type Headers = HashMap<HeaderName, HeaderValue>;
type Answer<T> = Result<T, StreamableHttpError<reqwest::Error>>;
/// The token to go on with; `None`: only a sign-in helps.
type Token = Result<Option<String>, AuthError>;

/// The end of an asking that has none of its own.
const CUT_OFF: &str = "the request for a token was cut off";

/// The client of one connection. The clones share the sign-in.
#[derive(Clone)]
pub(crate) struct SignedInClient {
    http: Client,
    /// Held while the token is asked for or renewed: one at a time.
    sign_in: Arc<Mutex<SignIn>>,
    records: Records,
    address: Address,
    renewal: Renewal,
    /// [`Self::until`].
    closed: CancellationToken,
}

/// The sign-in of a connection.
struct SignIn {
    manager: AuthorizationManager,
    /// How the last asking ended, for the requests that have waited for it.
    last: Option<Token>,
}

impl SignIn {
    /// The token now, a new one if it is over by the clock. If it is still `refused`, which the server does
    /// not take, a new one if `may_renew`, else the same: another request may still renew it.
    async fn ask(&self, refused: Option<String>, may_renew: bool) -> Token {
        let current = known(self.manager.get_access_token().await)?;
        if refused.is_none() || current != refused || !may_renew {
            return Ok(current);
        }
        let renewed = self.manager.refresh_token().await.map(|tokens| {
            let tokens = serde_json::to_value(&tokens).unwrap_or_default();
            tokens["access_token"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        });
        known(renewed)
    }

    /// The end of the last asking, for a request that has waited for it, unless it is the token `refused`.
    fn shared(&self, refused: Option<&str>) -> Option<Token> {
        match self.last.as_ref()? {
            Ok(Some(token)) if Some(token.as_str()) == refused => None,
            end => Some(copy(end)),
        }
    }
}

impl SignedInClient {
    /// `address`: what `manager` has the sign-in of, which lies in `records`.
    pub(super) fn new(
        http: Client,
        manager: AuthorizationManager,
        records: Records,
        address: Address,
        renewal: Renewal,
    ) -> Self {
        let sign_in = SignIn {
            manager,
            last: None,
        };
        Self {
            http,
            sign_in: Arc::new(Mutex::new(sign_in)),
            records,
            address,
            renewal,
            closed: CancellationToken::new(),
        }
    }

    /// For the connection that ends with `closed`: after that neither a message nor a request for the stream
    /// of events is sent, only the DELETE that ends the session. `rmcp` itself does not look at it before the
    /// handshake is over, so a start that was given up would go on when its token comes. Later `rmcp` ends the
    /// task that asks for the stream when it closes the transport; the client does not count on that.
    pub(crate) fn until(mut self, closed: CancellationToken) -> Self {
        self.closed = closed;
        self
    }

    /// `answer`, unless the connection is closed first ([`Self::until`]): the request is dropped then. A
    /// renewal of the sign-in that it waits for goes on, on its own task.
    async fn unless_closed<T: Send>(
        &self,
        answer: impl Future<Output = Answer<T>> + Send,
    ) -> Answer<T> {
        tokio::select! {
            biased;
            () = self.closed.cancelled() => Err(StreamableHttpError::TransportChannelClosed),
            answer = answer => answer,
        }
    }

    /// The token for a request, or the one to go on with after the server has refused the token `refused`
    /// ([`SignIn::ask`]). Whoever has to wait for another request that asks gets what that one gets, also a
    /// failure. Dropped, it leaves a renewal that has begun to its end.
    async fn token(&self, refused: Option<&str>, may_renew: bool) -> Token {
        let free = Arc::clone(&self.sign_in).try_lock_owned();
        let mut sign_in = match free {
            Ok(sign_in) => sign_in,
            Err(_) => {
                let sign_in = Arc::clone(&self.sign_in).lock_owned().await;
                if let Some(end) = sign_in.shared(refused) {
                    return end;
                }
                sign_in
            }
        };
        sign_in.last = None;
        self.renewed_elsewhere().await;
        // What those who wait get if the task panics. Only from here on: a request that is given up before has
        // asked for nothing.
        sign_in.last = Some(Err(AuthError::InternalError(CUT_OFF.to_owned())));
        let refused = refused.map(str::to_owned);
        let running = self.renewal.run();
        let asked = tokio::spawn(async move {
            // To the end, when the sign-in is stored.
            let _running = running;
            let end = sign_in.ask(refused, may_renew).await;
            sign_in.last = Some(copy(&end));
            end
        });
        let end = asked.await;
        end.unwrap_or_else(|error| Err(AuthError::InternalError(error.to_string())))
    }

    /// Waits while another program or another connection renews the same sign-in: the stored token is about
    /// to be replaced.
    async fn renewed_elsewhere(&self) {
        if self.records.is_locked(&self.address) {
            let _under_way = self.renewal.begin(Step::Refresh);
            self.records.unlocked(&self.address).await;
        }
    }

    /// Without a challenge header `rmcp` gives the HTTP status followed by the server's text.
    pub(crate) fn is_401(error: &StreamableHttpError<reqwest::Error>) -> bool {
        match error {
            StreamableHttpError::AuthRequired(_) => true,
            StreamableHttpError::UnexpectedServerResponse(answer) => answer.starts_with("HTTP 401"),
            _ => false,
        }
    }

    /// The answer to the request `call` makes with a token. Refused, it is made again with a renewed one,
    /// and once more if that has been replaced meanwhile too. A refusal after that is one of the sign-in.
    async fn request<T, F>(&self, call: impl Fn(Option<String>) -> F + Send + Sync) -> Answer<T>
    where
        T: Send,
        F: Future<Output = Answer<T>> + Send,
    {
        let mut token = self.token(None, true).await?;
        let mut answer = call(token.clone()).await;
        for may_renew in [true, false] {
            let (Some(refused), Err(error)) = (&token, &answer) else {
                break;
            };
            if !Self::is_401(error) {
                break;
            }
            let next = self.token(Some(refused), may_renew).await?;
            if next.is_none() || next == token {
                break;
            }
            answer = call(next.clone()).await;
            token = next;
        }
        answer
    }
}

/// `None`: there is no token, and only a sign-in brings one.
fn known(token: Result<String, AuthError>) -> Token {
    match token {
        Ok(token) => Ok(Some(token)),
        Err(AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// `end` for another request. The kinds of errors a caller tells apart stay.
fn copy(end: &Token) -> Token {
    match end {
        Ok(token) => Ok(token.clone()),
        Err(AuthError::TokenRefreshFailed(said)) => {
            Err(AuthError::TokenRefreshFailed(said.clone()))
        }
        Err(AuthError::CredentialStoreError(why)) => {
            Err(AuthError::CredentialStoreError(why.clone()))
        }
        Err(error) => Err(AuthError::InternalError(error.to_string())),
    }
}

/// The settings of the transport give no token of their own: the argument for one is always empty.
impl StreamableHttpClient for SignedInClient {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        headers: Headers,
    ) -> Answer<StreamableHttpPostResponse> {
        let limits = StreamableHttpResponseLimits::default();
        self.post_message_with_response_limits(
            uri,
            message,
            session_id,
            auth_header,
            headers,
            limits,
        )
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
        limits: StreamableHttpResponseLimits,
    ) -> Answer<StreamableHttpPostResponse> {
        let answer = self.request(|token| {
            self.http.post_message_with_response_limits(
                Arc::clone(&uri),
                message.clone(),
                session_id.clone(),
                token,
                headers.clone(),
                limits,
            )
        });
        self.unless_closed(answer).await
    }

    /// Sent when the connection is closed already, so not under [`Self::unless_closed`].
    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        _: Option<String>,
        headers: Headers,
    ) -> Answer<()> {
        self.request(|token| {
            let (uri, session_id) = (Arc::clone(&uri), Arc::clone(&session_id));
            self.http
                .delete_session(uri, session_id, token, headers.clone())
        })
        .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        headers: Headers,
    ) -> Answer<BoxedSseResponse> {
        let limits = StreamableHttpResponseLimits::default();
        self.get_stream_with_max_sse_event_size(
            uri,
            session_id,
            last_event_id,
            auth_header,
            headers,
            limits.max_sse_event_size,
        )
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        _: Option<String>,
        headers: Headers,
        max_sse_event_size: usize,
    ) -> Answer<BoxedSseResponse> {
        let answer = self.request(|token| {
            self.http.get_stream_with_max_sse_event_size(
                Arc::clone(&uri),
                session_id.clone(),
                last_event_id.clone(),
                token,
                headers.clone(),
                max_sse_event_size,
            )
        });
        self.unless_closed(answer).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use naparnik_core::proxy::ProxyChoice;
    use naparnik_testkit::oauth::{OAuthMcpServer, OAuthScript, Refresh, browse};
    use rmcp::transport::auth::{CredentialStore, StoredCredentials};
    use rmcp::transport::streamable_http_client::AuthRequiredError;
    use tokio::sync::Barrier;

    use super::*;
    use crate::oauth;
    use crate::secrets::Secrets;

    /// A server the user is signed in to.
    struct Signed {
        site: OAuthMcpServer,
        address: Address,
        records: Records,
        secrets: Secrets,
        proxy: Arc<ProxyChoice>,
        _dir: tempfile::TempDir,
    }

    impl Signed {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let site = OAuthMcpServer::start(OAuthScript::default()).await.unwrap();
            let signed = Self {
                address: Address::of(&site.url).unwrap(),
                records: Records::new(dir.path().join("mcp-auth")),
                secrets: Secrets::default(),
                proxy: Arc::default(),
                site,
                _dir: dir,
            };
            let opened = |address: &str| {
                let address = address.to_owned();
                drop(tokio::spawn(async move { browse(&address).await }));
            };
            let (address, records) = (&signed.address, &signed.records);
            let (secrets, proxy) = (&signed.secrets, &signed.proxy);
            let end = oauth::sign_in(address, None, records, secrets, proxy, opened).await;
            end.unwrap();
            signed
        }

        /// The client of a new connection, as another program has one.
        async fn client(&self) -> SignedInClient {
            let (secrets, proxy) = (&self.secrets, &self.proxy);
            let renewal = Renewal::default();
            let client = oauth::signed_in(&self.address, &self.records, secrets, proxy, &renewal);
            client.await.unwrap().unwrap()
        }

        fn refresh(&self, refresh: Refresh) {
            self.site.script(|script| script.refresh = refresh);
        }

        fn refreshes(&self) -> usize {
            let lines = self.site.log.lines();
            let refreshes = lines.iter().filter(|line| *line == "token refresh_token");
            refreshes.count()
        }

        /// The last access token.
        fn newest(&self) -> String {
            let secrets = self.site.secrets().into_iter();
            let mut tokens = secrets.filter(|secret| secret.starts_with("fake-access"));
            tokens.next_back().unwrap()
        }
    }

    fn refused<T>() -> Answer<T> {
        let error = AuthRequiredError::new("Bearer".to_owned());
        Err(StreamableHttpError::AuthRequired(error))
    }

    /// Several requests are refused at once and the renewal fails: it is asked for once, all of them get its
    /// end, and the next request asks again.
    #[tokio::test]
    async fn those_who_wait_share_a_failed_renewal() {
        for (status, error) in [(500, "server_error"), (400, "invalid_grant")] {
            let signed = Signed::new().await;
            let client = signed.client().await;
            let old = signed.newest();
            signed.refresh(Refresh::Fails(status, error));
            let together = Barrier::new(3);
            let call = |_: Option<String>| async {
                together.wait().await;
                refused::<()>()
            };
            let ends = tokio::join!(
                client.request(call),
                client.request(call),
                client.request(call)
            );
            for end in [ends.0, ends.1, ends.2] {
                let right = match &end {
                    Err(StreamableHttpError::Auth(AuthError::TokenRefreshFailed(_))) => {
                        status == 500
                    }
                    Err(StreamableHttpError::AuthRequired(_)) => status == 400,
                    _ => false,
                };
                assert!(right, "{status}: {end:?}");
            }
            assert_eq!(signed.refreshes(), 1, "{status}");

            signed.refresh(Refresh::Normally);
            let call = |token: Option<String>| {
                let good = token.is_some_and(|token| token != old);
                std::future::ready(if good { Ok(()) } else { refused() })
            };
            assert!(client.request(call).await.is_ok(), "{status}");
            assert_eq!(signed.refreshes(), 2, "{status}");
        }
    }

    /// Counts how often the sign-in is asked for, and panics.
    struct Panics(Arc<AtomicUsize>);

    #[async_trait::async_trait]
    impl CredentialStore for Panics {
        async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            panic!("invented");
        }

        async fn save(&self, _: StoredCredentials) -> Result<(), AuthError> {
            Ok(())
        }

        async fn clear(&self) -> Result<(), AuthError> {
            Ok(())
        }
    }

    /// The task that asks for the token panics: whoever waits for it gets a failure too and does not ask in
    /// turn; the next request asks again.
    #[tokio::test]
    async fn those_who_wait_share_a_panic() {
        let signed = Signed::new().await;
        let client = signed.client().await;
        let asked = Arc::new(AtomicUsize::new(0));
        let store = Panics(Arc::clone(&asked));
        client
            .sign_in
            .lock()
            .await
            .manager
            .set_credential_store(store);
        // On this one thread all three have come before the task of the first one runs.
        let ends = tokio::join!(
            client.token(None, true),
            client.token(None, true),
            client.token(None, true)
        );
        for end in [ends.0, ends.1, ends.2] {
            assert!(matches!(end, Err(AuthError::InternalError(_))), "{end:?}");
        }
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert!(client.token(None, true).await.is_err());
        assert_eq!(asked.load(Ordering::Relaxed), 2);
    }

    /// The new token is refused too, because another program is just renewing it: the request waits for that
    /// and is made once more with the token stored then.
    #[tokio::test]
    async fn a_token_that_is_replaced_elsewhere_is_waited_for() {
        let signed = Arc::new(Signed::new().await);
        let (one, other) = (signed.client().await, signed.client().await);
        let calls = AtomicUsize::new(0);
        let call = |token: Option<String>| {
            let number = calls.fetch_add(1, Ordering::Relaxed);
            let (signed, other) = (Arc::clone(&signed), other.clone());
            async move {
                if number == 0 {
                    return refused();
                }
                if number > 1 {
                    return Ok(token);
                }
                signed.refresh(Refresh::HeldBack);
                tokio::spawn(async move {
                    let call = |now: Option<String>| {
                        std::future::ready(if now == token { refused() } else { Ok(()) })
                    };
                    other.request(call).await
                });
                while signed.refreshes() < 2 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                tokio::spawn(async move {
                    // Only a request that does not wait needs the time to show.
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    signed.refresh(Refresh::Normally);
                });
                refused()
            }
        };
        let token = one.request(call).await.unwrap();
        assert_eq!(token, Some(signed.newest()));
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        assert_eq!(signed.refreshes(), 2);
    }

    /// The stream of events and the end of a session go with the token, as the calls do, and with a new one
    /// when it is over.
    #[tokio::test]
    async fn the_stream_and_the_end_of_a_session_carry_the_token() {
        let signed = Signed::new().await;
        let client = signed.client().await;
        let uri: Arc<str> = signed.site.url.as_str().into();
        let session: Arc<str> = "no-such-session".into();
        let old = signed.newest();
        signed.site.expire_access();
        let stream = client.get_stream(
            Arc::clone(&uri),
            Some(Arc::clone(&session)),
            None,
            None,
            Headers::new(),
        );
        // There is no such session.
        assert!(stream.await.is_err());
        let new = signed.newest();
        assert_ne!(new, old);
        let _ = client
            .delete_session(uri, session, None, Headers::new())
            .await;
        let lines = signed.site.log.lines();
        // Without a token only the sign-in has looked for the metadata here.
        let sent = lines.iter().filter(|line| line.contains(" Bearer "));
        let sent: Vec<&str> = sent.map(String::as_str).collect();
        let expected = [
            format!("mcp GET Bearer {old}"),
            format!("mcp GET Bearer {new}"),
            format!("mcp DELETE Bearer {new}"),
        ];
        assert_eq!(sent, expected);
    }
}
