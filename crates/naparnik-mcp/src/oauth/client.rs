//! The requests to a server with the stored sign-in. `rmcp` has such a client too, but each of its requests
//! that is refused gets a new token, also when another one has got it meanwhile. Many authorization servers
//! let only the newest token in, so several requests at once would take the tokens from each other, and a
//! good sign-in would look refused.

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

type Headers = HashMap<HeaderName, HeaderValue>;
type Answer<T> = Result<T, StreamableHttpError<reqwest::Error>>;

/// The client of one connection. The clones share the sign-in.
#[derive(Clone)]
pub(crate) struct SignedInClient {
    http: Client,
    /// Held while the token is renewed: one renewal at a time.
    manager: Arc<Mutex<AuthorizationManager>>,
}

impl SignedInClient {
    pub(super) fn new(http: Client, manager: AuthorizationManager) -> Self {
        Self {
            http,
            manager: Arc::new(Mutex::new(manager)),
        }
    }

    /// The token to go on with after the server has refused the token `refused`: the one another request
    /// has got meanwhile, else a new one if `may_renew`. `None`: only a sign-in helps.
    async fn token_after(
        &self,
        refused: &str,
        may_renew: bool,
    ) -> Result<Option<String>, AuthError> {
        let manager = self.manager.lock().await;
        let current = known(manager.get_access_token().await)?;
        if current.as_deref() != Some(refused) {
            return Ok(current);
        }
        if !may_renew {
            return Ok(None);
        }
        let renewed = manager.refresh_token().await.map(|tokens| {
            let tokens = serde_json::to_value(&tokens).unwrap_or_default();
            tokens["access_token"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        });
        known(renewed)
    }

    /// The answer to the request `call` makes with a token. Refused, it is made again with a renewed one,
    /// and once more if that has been replaced meanwhile too. A refusal after that is one of the sign-in.
    async fn request<T, F>(&self, call: impl Fn(Option<String>) -> F + Send + Sync) -> Answer<T>
    where
        T: Send,
        F: Future<Output = Answer<T>> + Send,
    {
        let mut token = known(self.manager.lock().await.get_access_token().await)?;
        let mut answer = call(token.clone()).await;
        for may_renew in [true, false] {
            let (Some(refused), Err(StreamableHttpError::AuthRequired(_))) = (&token, &answer)
            else {
                break;
            };
            let next = self.token_after(refused, may_renew).await?;
            if next.is_none() {
                break;
            }
            answer = call(next.clone()).await;
            token = next;
        }
        answer
    }
}

/// `None`: there is no token, and only a sign-in brings one.
fn known(token: Result<String, AuthError>) -> Result<Option<String>, AuthError> {
    match token {
        Ok(token) => Ok(Some(token)),
        Err(AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_)) => Ok(None),
        Err(error) => Err(error),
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
        self.request(|token| {
            self.http.post_message_with_response_limits(
                Arc::clone(&uri),
                message.clone(),
                session_id.clone(),
                token,
                headers.clone(),
                limits,
            )
        })
        .await
    }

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
        self.request(|token| {
            self.http.get_stream_with_max_sse_event_size(
                Arc::clone(&uri),
                session_id.clone(),
                last_event_id.clone(),
                token,
                headers.clone(),
                max_sse_event_size,
            )
        })
        .await
    }
}
