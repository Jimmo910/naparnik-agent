//! The HTTP client: every endpoint of `docs/NAPARNIK_API.md` §2, the message stream, retries and
//! timeouts.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{Method, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::assembler::{MessageAssembler, StreamEvent};
use crate::base_url;
use crate::error::{ApiError, BuildError, TimeoutKind};
use crate::key::ApiKey;
use crate::sse::SseDecoder;
use crate::text;
use crate::types::{
    Budget, CompactStatus, ContextTokens, Conversation, ConversationList, ConversationParams,
    CreatedConversation, OutgoingMessage,
};

pub(crate) mod attachments;
mod budget;
pub(crate) mod response;

use response::{Body, ReadError};

/// The production server.
pub const DEFAULT_BASE_URL: &str = "https://code.1c.ai";

/// Events of one message stream. HTTP errors before the stream are returned by
/// [`Client::send_message`] itself.
///
/// Log [`ApiError::Decode`] and keep reading. An oversized event ends the stream like EOF.
/// Any other error (`Stream`, `Network`, `Timeout`) is the last item.
/// A stream closed without what its request asked for ends with
/// `Network` too ([`MessageAssembler::cut`]).
pub type EventStream = Pin<Box<dyn Stream<Item = Result<StreamEvent, ApiError>> + Send>>;

/// The pause used between retries; replaceable so tests do not wait.
pub type SleepFn = Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// The proxy for an address, asked for every connection; `None`: directly.
pub type ProxyFn = Arc<dyn Fn(&Url) -> Option<String> + Send + Sync>;

/// When and how often to repeat a request. Single-use attachment uploads are never replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Extra attempts after a network failure or a timeout. A connection that was never
    /// established (DNS failure, refused, connect timeout) is repeated for every request, POST
    /// and the message stream included: nothing was sent. Other failures repeat only GET, PUT and
    /// DELETE; a stream that started is never repeated.
    pub network_retries: u32,
    /// Extra attempts after HTTP 5xx (ordinary requests only).
    pub server_error_retries: u32,
    /// Total attempts when the server answers 429 (too many requests) or 423 (locked: the server
    /// is busy with the resource); any request: nothing was stored.
    pub rate_limit_attempts: u32,
    /// First pause; doubles on every 429 or 423. `Retry-After` (seconds) wins when present.
    pub base_delay: Duration,
    /// Upper bound of one pause.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            network_retries: 1,
            server_error_retries: 1,
            rate_limit_attempts: 3,
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
        }
    }
}

/// Builds a [`Client`].
pub struct ClientBuilder {
    key: ApiKey,
    base_url: String,
    connect_timeout: Duration,
    request_timeout: Duration,
    compact_timeout: Duration,
    stream_idle_timeout: Duration,
    user_agent: String,
    retry: RetryPolicy,
    sleep: SleepFn,
    resolver: Option<Arc<dyn reqwest::dns::Resolve>>,
    proxy: Option<ProxyFn>,
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder")
            .field("key", &self.key)
            .field("base_url", &self.base_url)
            .field("connect_timeout", &self.connect_timeout)
            .field("request_timeout", &self.request_timeout)
            .field("stream_idle_timeout", &self.stream_idle_timeout)
            .field("user_agent", &self.user_agent)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

impl ClientBuilder {
    /// Defaults: `https://code.1c.ai`, connect 10 s, request 60 s, stream idle 300 s.
    pub fn new(key: ApiKey) -> Self {
        Self {
            key,
            base_url: DEFAULT_BASE_URL.to_owned(),
            connect_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(60),
            compact_timeout: Duration::from_secs(300),
            stream_idle_timeout: Duration::from_secs(300),
            user_agent: format!("naparnik-agent/{}", crate::VERSION),
            retry: RetryPolicy::default(),
            sleep: Arc::new(|d| Box::pin(tokio::time::sleep(d))),
            resolver: None,
            proxy: None,
        }
    }

    /// Server address without `/public/v1` (a path prefix is kept).
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Longest time to establish a connection: DNS lookup, TCP connect and the TLS handshake.
    /// Running out of it is [`TimeoutKind::Connect`] (retried once, see [`RetryPolicy`]), told
    /// apart from a slow answer ([`TimeoutKind::Request`]).
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Whole-request timeout of ordinary requests. During an attachment upload this limits
    /// each pause in body progress and the wait for the response after the last chunk.
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Whole-request timeout of `compact` (the server compacts synchronously).
    pub fn compact_timeout(mut self, timeout: Duration) -> Self {
        self.compact_timeout = timeout;
        self
    }

    /// Longest silence allowed in a message stream (also the wait for its response headers).
    pub fn stream_idle_timeout(mut self, timeout: Duration) -> Self {
        self.stream_idle_timeout = timeout;
        self
    }

    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    pub fn retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Replaces the system DNS resolver (tests use it to fail or stall a lookup).
    pub fn dns_resolver(mut self, resolver: Arc<dyn reqwest::dns::Resolve>) -> Self {
        self.resolver = Some(resolver);
        self
    }

    /// Chooses the proxy instead of the proxy variables, which act without this.
    pub fn proxy(mut self, choose: ProxyFn) -> Self {
        self.proxy = Some(choose);
        self
    }

    /// Replaces the pause between retries (tests pass one that returns at once).
    pub fn sleep_fn(mut self, sleep: SleepFn) -> Self {
        self.sleep = sleep;
        self
    }

    pub fn build(self) -> Result<Client, BuildError> {
        let base = base_url::parse(&self.base_url)?;
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, auth_header(&self.key)?);
        let mut http = reqwest::Client::builder()
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(self.user_agent)
            .connect_timeout(self.connect_timeout);
        if let Some(resolver) = self.resolver {
            http = http.dns_resolver2(resolver);
        }
        if let Some(choose) = self.proxy {
            http = http.proxy(reqwest::Proxy::custom(move |url| choose(url)));
        }
        let http = http.build().map_err(|e| BuildError::Http {
            message: error_chain(&e),
        })?;
        Ok(Client {
            http,
            on_budget: None,
            base,
            key: self.key,
            request_timeout: self.request_timeout,
            compact_timeout: self.compact_timeout,
            stream_idle_timeout: self.stream_idle_timeout,
            retry: self.retry,
            sleep: self.sleep,
        })
    }
}

/// `Bearer <key>`, marked sensitive so that it is never shown by `Debug` or logged by the HTTP
/// stack.
fn auth_header(key: &ApiKey) -> Result<HeaderValue, BuildError> {
    let mut value =
        HeaderValue::from_str(&format!("Bearer {}", key.expose_secret())).map_err(|_| {
            BuildError::Http {
                message: crate::KeyError::InvalidCharacters.to_string(),
            }
        })?;
    value.set_sensitive(true);
    Ok(value)
}

/// Client of the Naparnik API. Cheap to clone.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    on_budget: Option<budget::Observer>,
    base: Url,
    /// Redact echoed secrets and verify the key used for attachment consent.
    key: ApiKey,
    request_timeout: Duration,
    compact_timeout: Duration,
    stream_idle_timeout: Duration,
    retry: RetryPolicy,
    sleep: SleepFn,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("base", &self.base.as_str())
            .field("request_timeout", &self.request_timeout)
            .field("stream_idle_timeout", &self.stream_idle_timeout)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
struct TitleResponse {
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CompactResponse {
    #[serde(default)]
    result: Option<CompactResult>,
}

#[derive(Debug, Deserialize)]
struct CompactResult {
    #[serde(default)]
    status: Option<String>,
}

impl Client {
    /// Observe each successful [`Self::budget`] call on this client or its clones.
    /// Limits without a reported percentage are absent. The observer should not block.
    pub fn on_budget(mut self, observe: impl Fn(&Budget) + Send + Sync + 'static) -> Self {
        self.on_budget = Some(Arc::new(observe));
        self
    }

    /// A client with default settings for this key.
    pub fn new(key: ApiKey) -> Result<Self, BuildError> {
        ClientBuilder::new(key).build()
    }

    /// The server address this client talks to.
    pub fn base_url(&self) -> &str {
        self.base.as_str()
    }

    /// `POST /conversations`.
    pub async fn create_conversation(
        &self,
        params: &ConversationParams,
    ) -> Result<CreatedConversation, ApiError> {
        let body = self.encode(params)?;
        let bytes = self
            .call(Method::POST, self.url(&["conversations"], &[]), Some(body))
            .await?;
        self.parse(&bytes)
    }

    /// `GET /conversations?limit=&offset=` (`limit` 1-100).
    pub async fn list_conversations(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<ConversationList, ApiError> {
        let query = [("limit", limit.to_string()), ("offset", offset.to_string())];
        let bytes = self
            .call(Method::GET, self.url(&["conversations"], &query), None)
            .await?;
        self.parse(&bytes)
    }

    /// `GET /conversations/{uuid}`.
    pub async fn get_conversation(&self, conversation: &str) -> Result<Conversation, ApiError> {
        let bytes = self
            .call_with_timeout(
                Method::GET,
                self.url(&["conversations", conversation], &[]),
                None,
                self.request_timeout,
                Body::Conversation,
            )
            .await?;
        self.parse(&bytes)
    }

    /// `DELETE /conversations/{uuid}`.
    pub async fn delete_conversation(&self, conversation: &str) -> Result<(), ApiError> {
        self.call(
            Method::DELETE,
            self.url(&["conversations", conversation], &[]),
            None,
        )
        .await?;
        Ok(())
    }

    /// `POST /conversations/{uuid}/title`: the server invents a title. 424 means "not enough
    /// context" ([`crate::ErrorKind::InsufficientContext`]).
    pub async fn generate_title(&self, conversation: &str) -> Result<String, ApiError> {
        let bytes = self
            .call(
                Method::POST,
                self.url(&["conversations", conversation, "title"], &[]),
                None,
            )
            .await?;
        self.parse::<TitleResponse>(&bytes)?
            .title
            .ok_or_else(|| self.missing_field("title"))
    }

    /// `PUT /conversations/{uuid}/title`.
    pub async fn set_title(&self, conversation: &str, title: &str) -> Result<(), ApiError> {
        let body = self.encode(&serde_json::json!({ "title": title }))?;
        self.call(
            Method::PUT,
            self.url(&["conversations", conversation, "title"], &[]),
            Some(body),
        )
        .await?;
        Ok(())
    }

    /// `POST /conversations/{uuid}/compact` (synchronous on the server).
    pub async fn compact(
        &self,
        conversation: &str,
        instruction: &str,
    ) -> Result<CompactStatus, ApiError> {
        let body = self.encode(&serde_json::json!({ "instruction": instruction }))?;
        let bytes = self
            .call_with_timeout(
                Method::POST,
                self.url(&["conversations", conversation, "compact"], &[]),
                Some(body),
                self.compact_timeout,
                Body::Ordinary,
            )
            .await?;
        self.parse::<CompactResponse>(&bytes)?
            .result
            .and_then(|r| r.status)
            .map(|s| CompactStatus::parse(&s))
            .ok_or_else(|| self.missing_field("result.status"))
    }

    /// `GET /conversations/{uuid}/context_tokens`. Pass a message uuid for a specific branch.
    /// Both `None` and `Some("latest")` omit the parameter. A 404 means the count is unavailable.
    pub async fn context_tokens(
        &self,
        conversation: &str,
        branch: Option<&str>,
    ) -> Result<ContextTokens, ApiError> {
        let query: Vec<(&str, String)> = branch
            .filter(|&b| b != "latest")
            .map(|b| ("branch", b.to_owned()))
            .into_iter()
            .collect();
        let bytes = self
            .call(
                Method::GET,
                self.url(&["conversations", conversation, "context_tokens"], &query),
                None,
            )
            .await?;
        self.parse(&bytes)
    }

    /// `POST /conversations/{uuid}/messages`: sends one message and returns its event stream.
    ///
    /// An HTTP error (401, 402, 422, ...) comes back from this call; errors that happen after the
    /// stream started (an error packet, a broken connection, silence longer than the idle
    /// timeout) are the last item of the stream. 429 and 423 are retried; the stream itself never
    /// is.
    pub async fn send_message(
        &self,
        conversation: &str,
        message: &OutgoingMessage,
    ) -> Result<EventStream, ApiError> {
        let url = self.url(&["conversations", conversation, "messages"], &[]);
        let body = self.encode(message)?;
        let mut attempt = 0u32;
        let mut connect_failures = 0u32;
        let response = loop {
            attempt += 1;
            let request = self
                .http
                .post(url.clone())
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "text/event-stream")
                .body(body.clone());
            tracing::debug!(url = %url, role = ?message.role, attempt, "send message");
            let response =
                match tokio::time::timeout(self.stream_idle_timeout, request.send()).await {
                    Err(_) => {
                        return Err(ApiError::Timeout {
                            kind: TimeoutKind::StreamIdle,
                        });
                    }
                    Ok(Err(e)) => {
                        // Only a connection that was never established is safe to repeat.
                        if e.is_connect() && connect_failures < self.retry.network_retries {
                            connect_failures += 1;
                            (self.sleep)(self.retry.base_delay).await;
                            continue;
                        }
                        return Err(self.transport_error(&e));
                    }
                    Ok(Ok(r)) => r,
                };
            if response.status().is_success() {
                break response;
            }
            let status = response.status().as_u16();
            let retry_after = retry_after(response.headers());
            let bytes = self.read_error_body(response).await;
            if matches!(status, 423 | 429) && attempt < self.retry.rate_limit_attempts {
                (self.sleep)(self.rate_limit_delay(attempt, retry_after)).await;
                continue;
            }
            return Err(self.http_error(status, &bytes, retry_after));
        };
        Ok(event_stream(
            response.bytes_stream(),
            self.stream_idle_timeout,
            MessageAssembler::for_outgoing(message),
            self.key.clone(),
        ))
    }

    async fn read_error_body(&self, response: reqwest::Response) -> Bytes {
        match tokio::time::timeout(self.request_timeout, response.bytes()).await {
            Ok(Ok(bytes)) => bytes,
            _ => Bytes::new(),
        }
    }

    fn http_error(&self, status: u16, body: &[u8], retry_after: Option<Duration>) -> ApiError {
        ApiError::http_body(status, body, Some(&self.key), retry_after)
    }

    fn response_error(&self, error: &ReadError) -> ApiError {
        match error {
            ReadError::Transport(e) => self.transport_error(e),
            ReadError::TooLarge => ApiError::ConversationTooLarge,
        }
    }

    /// A connect timeout (it covers DNS too) is [`TimeoutKind::Connect`].
    /// reqwest marks it both "connect" and "timeout".
    fn transport_error(&self, e: &reqwest::Error) -> ApiError {
        if e.is_connect() && e.is_timeout() {
            ApiError::Timeout {
                kind: TimeoutKind::Connect,
            }
        } else if e.is_timeout() {
            ApiError::Timeout {
                kind: TimeoutKind::Request,
            }
        } else {
            ApiError::Network {
                message: error_chain(e),
            }
            .redact(&self.key)
        }
    }

    fn url(&self, segments: &[&str], query: &[(&str, String)]) -> Url {
        let mut url = self.base.clone();
        if let Ok(mut path) = url.path_segments_mut() {
            path.pop_if_empty()
                .extend(["public", "v1"])
                .extend(segments);
        }
        if !query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(query.iter().map(|(k, v)| (*k, v.as_str())));
        }
        url
    }

    fn rate_limit_delay(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        let backoff = self
            .retry
            .base_delay
            .saturating_mul(2u32.saturating_pow(attempt.saturating_sub(1)));
        retry_after.unwrap_or(backoff).min(self.retry.max_delay)
    }

    /// An ordinary request with retries; returns the body of a 2xx answer.
    async fn call(
        &self,
        method: Method,
        url: Url,
        body: Option<Vec<u8>>,
    ) -> Result<Bytes, ApiError> {
        self.call_with_timeout(method, url, body, self.request_timeout, Body::Ordinary)
            .await
    }

    /// [`Client::call`] with its own whole-request timeout.
    ///
    /// Retries: GET, PUT and DELETE (no side effects on repeat) once after a network failure, a
    /// timeout or 5xx; POST only when the connection was not established (DNS failure, refused,
    /// connect timeout: nothing was sent). 429 and 423 are retried for all.
    async fn call_with_timeout(
        &self,
        method: Method,
        url: Url,
        body: Option<Vec<u8>>,
        timeout: Duration,
        response: Body,
    ) -> Result<Bytes, ApiError> {
        let idempotent = method != Method::POST;
        let mut attempt = 0u32;
        let mut network_failures = 0u32;
        let mut server_errors = 0u32;
        loop {
            attempt += 1;
            let mut request = self.http.request(method.clone(), url.clone());
            if let Some(body) = &body {
                request = request
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.clone());
            }
            tracing::debug!(%method, url = %url.as_str().replace(self.key.expose_secret(), "***"), attempt, "request");
            let (status, retry_after, bytes) = match response.read(request.timeout(timeout)).await {
                Ok(parts) => parts,
                Err(e) => {
                    let error = self.response_error(&e);
                    if network_failures < self.retry.network_retries && e.can_retry(idempotent) {
                        network_failures += 1;
                        tracing::debug!(error = %error, "retrying after a network failure");
                        (self.sleep)(self.retry.base_delay).await;
                        continue;
                    }
                    return Err(error);
                }
            };
            if status.is_success() {
                return Ok(bytes);
            }
            let status = status.as_u16();
            if matches!(status, 423 | 429) && attempt < self.retry.rate_limit_attempts {
                (self.sleep)(self.rate_limit_delay(attempt, retry_after)).await;
                continue;
            }
            if idempotent
                && (500..=599).contains(&status)
                && server_errors < self.retry.server_error_retries
            {
                server_errors += 1;
                (self.sleep)(self.retry.base_delay).await;
                continue;
            }
            return Err(self.http_error(status, &bytes, retry_after));
        }
    }

    fn encode<T: serde::Serialize>(&self, value: &T) -> Result<Vec<u8>, ApiError> {
        serde_json::to_vec(value)
            .map_err(|e| self.decode_error(format!("{}: {e}", text::ENCODE_ERROR)))
    }

    fn parse<T: DeserializeOwned>(&self, bytes: &[u8]) -> Result<T, ApiError> {
        serde_json::from_slice(bytes).map_err(|e| self.decode_error(e.to_string()))
    }

    fn missing_field(&self, name: &str) -> ApiError {
        self.decode_error(format!("{} {name}", text::MISSING_FIELD))
    }

    fn decode_error(&self, message: String) -> ApiError {
        ApiError::Decode { message }.redact(&self.key)
    }
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// The error text with its sources (reqwest hides the useful part in the chain).
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(s) = source {
        let part = s.to_string();
        if !message.contains(&part) {
            message.push_str(": ");
            message.push_str(&part);
        }
        source = s.source();
    }
    message
}

struct StreamState<S> {
    body: Pin<Box<S>>,
    key: ApiKey,
    decoder: SseDecoder,
    assembler: MessageAssembler,
    pending: VecDeque<Result<StreamEvent, ApiError>>,
    idle: Duration,
    done: bool,
}

impl<S> StreamState<S> {
    fn push_chunk(&mut self, bytes: Option<&[u8]>) {
        let packets = match bytes {
            Some(bytes) => self.decoder.feed(bytes),
            None => self.decoder.finish(),
        };
        for packet in packets {
            match packet {
                Ok(packet) => {
                    for event in self.assembler.feed(&packet) {
                        if let StreamEvent::StreamError {
                            error_type,
                            message,
                        } = event
                        {
                            let error = ApiError::Stream {
                                error_type,
                                message,
                            }
                            .with_attachment(packet.error.as_ref());
                            self.pending.push_back(Err(error));
                            self.done = true;
                            return;
                        }
                        self.pending.push_back(Ok(event));
                    }
                }
                Err(e) => self.pending.push_back(Err(e.into())),
            }
        }
        if bytes.is_none() || self.decoder.stopped() {
            self.pending.extend(self.assembler.cut().map(Err));
            self.done = true;
        }
    }
}

fn event_stream<S>(body: S, idle: Duration, assembler: MessageAssembler, key: ApiKey) -> EventStream
where
    S: Stream<Item = reqwest::Result<Bytes>> + Send + 'static,
{
    let state = StreamState {
        body: Box::pin(body),
        key,
        decoder: SseDecoder::new(),
        assembler,
        pending: VecDeque::new(),
        idle,
        done: false,
    };
    Box::pin(futures_util::stream::unfold(state, |mut st| async move {
        loop {
            if let Some(item) = st.pending.pop_front() {
                return Some((item.map_err(|e| e.redact(&st.key)), st));
            }
            if st.done {
                return None;
            }
            match tokio::time::timeout(st.idle, st.body.next()).await {
                Err(_) => {
                    st.done = true;
                    st.pending.push_back(Err(ApiError::Timeout {
                        kind: TimeoutKind::StreamIdle,
                    }));
                }
                Ok(Some(Ok(bytes))) => st.push_chunk(Some(&bytes)),
                Ok(Some(Err(e))) => {
                    st.done = true;
                    st.pending.push_back(Err(ApiError::Network {
                        message: format!("{}: {}", text::STREAM_CUT, error_chain(&e)),
                    }));
                }
                Ok(None) => st.push_chunk(None),
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> ApiKey {
        ApiKey::parse("unit-secret-key").unwrap()
    }

    #[tokio::test]
    async fn oversized_event_stops_reading_the_body() {
        let chunk = Bytes::from(vec![b'x'; 64 * 1024]);
        let body = futures_util::stream::iter((0..257).map(move |_| Ok(chunk.clone())))
            .chain(futures_util::stream::pending());
        let mut events = event_stream(body, Duration::from_secs(1), MessageAssembler::new(), key());
        assert!(matches!(
            events.next().await,
            Some(Err(ApiError::Decode { .. }))
        ));
        assert!(matches!(
            events.next().await,
            Some(Err(ApiError::Network { .. }))
        ));
        assert!(events.next().await.is_none());
    }

    #[test]
    fn authorization_header_is_sensitive() {
        let value = auth_header(&key()).unwrap();
        assert!(value.is_sensitive());
        assert_eq!(value.to_str().unwrap(), "Bearer unit-secret-key");
        assert!(!format!("{value:?}").contains("unit-secret-key"));
    }

    #[test]
    fn debug_never_shows_the_key() {
        let builder = ClientBuilder::new(key());
        assert!(!format!("{builder:?}").contains("unit-secret-key"));
        let client = builder.build().unwrap();
        assert!(!format!("{client:?}").contains("unit-secret-key"));
    }

    #[test]
    fn connect_timeout_defaults_to_ten_seconds() {
        let builder = ClientBuilder::new(key());
        assert_eq!(builder.connect_timeout, Duration::from_secs(10));
        assert_eq!(builder.request_timeout, Duration::from_secs(60));
    }

    #[test]
    fn urls_keep_a_path_prefix_and_encode_queries() {
        let client = ClientBuilder::new(key())
            .base_url("http://127.0.0.1:9/proxy/")
            .build()
            .unwrap();
        assert_eq!(
            client
                .url(
                    &["conversations", "c 1", "context_tokens"],
                    &[("branch", "m 1".into())]
                )
                .as_str(),
            "http://127.0.0.1:9/proxy/public/v1/conversations/c%201/context_tokens?branch=m+1"
        );
        let client = Client::new(key()).unwrap();
        assert_eq!(
            client.url(&["budget"], &[]).as_str(),
            "https://code.1c.ai/public/v1/budget"
        );
        assert_eq!(client.base_url(), "https://code.1c.ai/");
    }

    #[test]
    fn base_url_variants() {
        let base = |raw: &str| {
            ClientBuilder::new(key())
                .base_url(raw)
                .build()
                .map(|c| c.base_url().to_owned())
        };
        assert_eq!(
            base("https://code.1c.ai:443/public/v1/").unwrap(),
            "https://code.1c.ai/"
        );
        assert_eq!(
            base("https://code.1c.ai/public/v1").unwrap(),
            "https://code.1c.ai/"
        );
        assert_eq!(
            base("https://code.1c.ai/public/v1/").unwrap(),
            "https://code.1c.ai/"
        );
        assert_eq!(
            base(" https://proxy.invalid/naparnik/public/v1 ").unwrap(),
            "https://proxy.invalid/naparnik"
        );
        assert_eq!(
            base("http://127.0.0.1:8080").unwrap(),
            "http://127.0.0.1:8080/"
        );
        assert_eq!(base("http://127.1.2.3").unwrap(), "http://127.1.2.3/");
        assert_eq!(
            base("http://localhost:3000/").unwrap(),
            "http://localhost:3000/"
        );
        assert_eq!(base("http://[::1]:9/").unwrap(), "http://[::1]:9/");
        for remote in [
            "http://code.1c.ai",
            "http://192.0.2.5:8080",
            "http://[2001:db8::1]/",
        ] {
            let err = base(remote).unwrap_err();
            assert!(err.to_string().contains("http"), "{remote}: {err}");
        }
    }

    #[test]
    fn bad_base_urls_are_rejected() {
        for bad in [
            "not a url",
            "ftp://example.com",
            "mailto:x@y",
            "https://example.invalid:bad",
        ] {
            let err = ClientBuilder::new(key()).base_url(bad).build().unwrap_err();
            assert!(
                matches!(err, BuildError::InvalidBaseUrl { .. }),
                "{bad}: {err:?}"
            );
        }
    }

    #[test]
    fn rate_limit_delays_grow_and_respect_retry_after() {
        let client = Client::new(key()).unwrap();
        assert_eq!(client.rate_limit_delay(1, None), Duration::from_secs(1));
        assert_eq!(client.rate_limit_delay(2, None), Duration::from_secs(2));
        assert_eq!(client.rate_limit_delay(3, None), Duration::from_secs(4));
        assert_eq!(
            client.rate_limit_delay(1, Some(Duration::from_secs(7))),
            Duration::from_secs(7)
        );
        assert_eq!(
            client.rate_limit_delay(1, Some(Duration::from_secs(900))),
            Duration::from_secs(30)
        );
    }

    /// `Retry-After` in seconds is read as it is; a missing header, a negative, a fractional, a
    /// date and an overflowing value are not a number of seconds this client can use.
    #[test]
    fn retry_after_reads_only_whole_seconds() {
        let read = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::RETRY_AFTER, HeaderValue::from_str(value).unwrap());
            retry_after(&headers)
        };
        assert_eq!(retry_after(&HeaderMap::new()), None);
        assert_eq!(read("300"), Some(Duration::from_secs(300)));
        assert_eq!(read(" 5 "), Some(Duration::from_secs(5)));
        assert_eq!(read("0"), Some(Duration::ZERO));
        assert_eq!(read("-5"), None);
        assert_eq!(read("abc"), None);
        assert_eq!(read("1.5"), None);
        assert_eq!(read("Wed, 21 Oct 2015 07:28:00 GMT"), None);
        assert_eq!(read("18446744073709551616"), None);
    }
}
