//! A scripted HTTP/1.1 mock server on `127.0.0.1:0`.
//!
//! Requests must arrive in the order of [`MockServer::expect_request`] calls. Each request is recorded
//! (method, path with query, headers, body). A request that does not match the next expectation
//! is answered with HTTP 500 and remembered as a failure; [`MockServer::verify`] (or dropping the
//! server without calling it) fails the test with a readable message.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use futures_util::stream;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response, StatusCode};
use serde_json::Value;
use tokio::sync::oneshot;

mod body;
mod server;

type Body = BoxBody<Bytes, std::io::Error>;

/// A request the server received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    pub method: String,
    /// Path with the query string, e.g. `/public/v1/conversations?limit=10&offset=0`.
    pub path: String,
    /// Header names in lower case, in arrival order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RecordedRequest {
    /// The first header with this name (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body parsed as JSON; panics with the body text if it is not JSON.
    pub fn json(&self) -> Value {
        match serde_json::from_slice(&self.body) {
            Ok(v) => v,
            Err(e) => panic!(
                "request body of {} {} is not JSON ({e}): {}",
                self.method,
                self.path,
                String::from_utf8_lossy(&self.body)
            ),
        }
    }

    /// The body as text (lossy).
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

#[derive(Debug, Clone)]
enum BodyMatcher {
    Any,
    Empty,
    Json(Value),
    JsonContains(Value),
}

/// One expected request and the canned response to it.
#[derive(Debug, Clone)]
pub struct Expectation {
    method: String,
    path: String,
    body: BodyMatcher,
    response: MockResponse,
}

impl Expectation {
    /// Expects `method` on `path` (with the query string if the request has one). Answers 200 `{}`
    /// unless [`Expectation::respond`] says otherwise.
    pub fn new(method: &str, path: &str) -> Self {
        Self {
            method: method.to_ascii_uppercase(),
            path: path.to_owned(),
            body: BodyMatcher::Any,
            response: MockResponse::json(200, &serde_json::json!({})),
        }
    }

    pub fn get(path: &str) -> Self {
        Self::new("GET", path)
    }

    pub fn post(path: &str) -> Self {
        Self::new("POST", path)
    }

    pub fn put(path: &str) -> Self {
        Self::new("PUT", path)
    }

    pub fn delete(path: &str) -> Self {
        Self::new("DELETE", path)
    }

    /// The body must be exactly this JSON.
    pub fn json_body(mut self, body: Value) -> Self {
        self.body = BodyMatcher::Json(body);
        self
    }

    /// The body must be JSON containing these fields (recursively for objects).
    pub fn json_body_contains(mut self, body: Value) -> Self {
        self.body = BodyMatcher::JsonContains(body);
        self
    }

    /// The body must be empty.
    pub fn empty_body(mut self) -> Self {
        self.body = BodyMatcher::Empty;
        self
    }

    pub fn respond(mut self, response: MockResponse) -> Self {
        self.response = response;
        self
    }

    fn describe(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

#[derive(Debug, Clone)]
enum ResponseBody {
    Full(Vec<u8>),
    Paused(body::Paused),
    Chunks {
        chunks: Vec<Vec<u8>>,
        delay: Duration,
    },
}

/// A canned response.
#[derive(Debug, Clone)]
pub struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: ResponseBody,
    delay: Duration,
    abort: bool,
    disconnect: bool,
}

impl MockResponse {
    fn with_body(status: u16, content_type: &str, body: ResponseBody) -> Self {
        Self {
            status,
            headers: vec![("content-type".to_owned(), content_type.to_owned())],
            body,
            delay: Duration::ZERO,
            abort: false,
            disconnect: false,
        }
    }

    /// `status` with a JSON body.
    pub fn json(status: u16, body: &Value) -> Self {
        Self::with_body(
            status,
            "application/json",
            ResponseBody::Full(body.to_string().into_bytes()),
        )
    }

    /// `status` with no body (e.g. 204).
    pub fn empty(status: u16) -> Self {
        let mut r = Self::with_body(status, "text/plain", ResponseBody::Full(Vec::new()));
        r.headers.clear();
        r
    }

    /// `status` with a plain-text body.
    pub fn text(status: u16, body: &str) -> Self {
        Self::with_body(
            status,
            "text/plain",
            ResponseBody::Full(body.as_bytes().to_vec()),
        )
    }

    /// An API error body `{"error": ..., "error_type": ...}`.
    #[expect(clippy::needless_pass_by_value)] // gates: existing offender
    pub fn api_error(status: u16, error_type: &str, error: Value) -> Self {
        Self::json(
            status,
            &serde_json::json!({"error": error, "error_type": error_type}),
        )
    }

    /// 200 `text/event-stream` with the whole body at once.
    pub fn sse(body: impl Into<Vec<u8>>) -> Self {
        Self::with_body(200, "text/event-stream", ResponseBody::Full(body.into()))
    }

    /// 200 `text/event-stream` sent as separate chunks with `delay` before each one.
    pub fn sse_chunks(chunks: Vec<Vec<u8>>, delay: Duration) -> Self {
        Self::with_body(
            200,
            "text/event-stream",
            ResponseBody::Chunks { chunks, delay },
        )
    }

    /// Adds a response header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers
            .push((name.to_ascii_lowercase(), value.to_owned()));
        self
    }

    /// Waits before sending the status line and headers.
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// After the body, break the connection instead of ending the response properly.
    pub fn abort_after_body(mut self) -> Self {
        self.abort = true;
        self
    }

    /// Close the connection without any response (a network failure for the client).
    pub fn disconnect() -> Self {
        let mut r = Self::empty(500);
        r.disconnect = true;
        r
    }
}

#[derive(Debug, Default)]
struct State {
    expected: VecDeque<Expectation>,
    /// Matched in any order, before the ordered ones (requests of background jobs).
    any_order: Vec<Expectation>,
    received: Vec<RecordedRequest>,
    failures: Vec<String>,
    verified: bool,
}

/// The scripted mock server. Stops when dropped.
#[derive(Debug)]
pub struct MockServer {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
    shutdown: Option<server::Control>,
    thread: Option<JoinHandle<()>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MockServer {
    /// Starts the server on a free port of `127.0.0.1`.
    pub fn start() -> Self {
        Self::start_mode(false)
    }

    fn start_mode(tracked: bool) -> Self {
        let listener = match std::net::TcpListener::bind("127.0.0.1:0") {
            Ok(l) => l,
            Err(e) => panic!("mock server: cannot bind 127.0.0.1:0: {e}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => panic!("mock server: no local address: {e}"),
        };
        if let Err(e) = listener.set_nonblocking(true) {
            panic!("mock server: set_nonblocking: {e}");
        }
        let state = Arc::new(Mutex::new(State::default()));
        let (tx, rx) = oneshot::channel();
        let thread_state = Arc::clone(&state);
        let thread = std::thread::Builder::new()
            .name("naparnik-mock".to_owned())
            .spawn(move || serve(listener, thread_state, rx, tracked));
        let thread = match thread {
            Ok(t) => t,
            Err(e) => panic!("mock server: cannot spawn thread: {e}"),
        };
        Self {
            addr,
            state,
            shutdown: Some(server::Control::new(tx, tracked)),
            thread: Some(thread),
        }
    }

    /// Base URL, e.g. `http://127.0.0.1:41234`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Adds the next expected request.
    pub fn expect_request(&self, expectation: Expectation) -> &Self {
        lock(&self.state).expected.push_back(expectation);
        self
    }

    /// Adds an expected request that may come at any time, between the ordered ones (a
    /// background job). Checked before the ordered queue, by method and path.
    pub fn expect_any_order(&self, expectation: Expectation) -> &Self {
        lock(&self.state).any_order.push(expectation);
        self
    }

    /// Everything received so far, in order.
    pub fn received(&self) -> Vec<RecordedRequest> {
        lock(&self.state).received.clone()
    }

    /// `Ok` if every expectation was met and nothing unexpected came; otherwise the description.
    pub fn try_verify(&self) -> Result<(), String> {
        let mut state = lock(&self.state);
        state.verified = true;
        let mut msg = String::new();
        for f in &state.failures {
            let _ = writeln!(msg, "- {f}");
        }
        for e in state.expected.iter().chain(&state.any_order) {
            let _ = writeln!(msg, "- expected request was not received: {}", e.describe());
        }
        if msg.is_empty() {
            Ok(())
        } else {
            Err(format!("mock server: {msg}"))
        }
    }

    /// Panics with the description if [`MockServer::try_verify`] fails.
    pub fn verify(&self) {
        if let Err(msg) = self.try_verify() {
            panic!("{msg}");
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        if let Some(control) = self.shutdown.take() {
            control.stop();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let verified = lock(&self.state).verified;
        if !verified && !std::thread::panicking() {
            self.verify();
        }
    }
}

fn serve(
    listener: std::net::TcpListener,
    state: Arc<Mutex<State>>,
    mut shutdown: oneshot::Receiver<server::Shutdown>,
    tracked: bool,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(r) => r,
        Err(e) => panic!("mock server: cannot build runtime: {e}"),
    };
    let completed = runtime.block_on(async move {
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => l,
            Err(e) => panic!("mock server: listener: {e}"),
        };
        if tracked {
            return server::serve_tracked(listener, state, shutdown).await;
        }
        loop {
            tokio::select! {
                _ = &mut shutdown => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    tokio::spawn(server::connection(stream, Arc::clone(&state)));
                }
            }
        }
        None
    });
    drop(runtime);
    if let Some(completed) = completed {
        completed.report();
    }
}

/// Error returned by the service to make hyper drop the connection.
#[derive(Debug)]
struct Disconnect;

impl std::fmt::Display for Disconnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("mock: disconnect")
    }
}

impl std::error::Error for Disconnect {}

async fn handle(
    state: Arc<Mutex<State>>,
    req: Request<Incoming>,
) -> Result<Response<Body>, Disconnect> {
    let method = req.method().as_str().to_owned();
    let path = req
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_else(|| req.uri().path().to_owned());
    let headers = req
        .headers()
        .iter()
        .map(|(n, v)| {
            (
                n.as_str().to_owned(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let body = match req.into_body().collect().await {
        Ok(b) => b.to_bytes().to_vec(),
        Err(_) => Vec::new(),
    };
    let request = RecordedRequest {
        method,
        path,
        headers,
        body,
    };
    let outcome = {
        let mut st = lock(&state);
        st.received.push(request.clone());
        match_request(&mut st, &request)
    };
    match outcome {
        Ok(response) => respond(response).await,
        Err(failure) => {
            lock(&state).failures.push(failure.clone());
            Ok(plain_response(
                500,
                &serde_json::json!({"error": failure, "error_type": "mock_mismatch"}).to_string(),
            ))
        }
    }
}

fn match_request(state: &mut State, request: &RecordedRequest) -> Result<MockResponse, String> {
    let got = format!("{} {}", request.method, request.path);
    if let Some(i) = state
        .any_order
        .iter()
        .position(|e| e.method == request.method && e.path == request.path)
    {
        let exp = state.any_order.remove(i);
        check_body(&exp.body, request).map_err(|why| format!("body mismatch for {got}: {why}"))?;
        return Ok(exp.response);
    }
    let Some(next) = state.expected.front() else {
        return Err(format!(
            "unexpected request {got}: no more requests were expected"
        ));
    };
    if next.method != request.method || next.path != request.path {
        return Err(format!(
            "unexpected request {got}: expected {}",
            next.describe()
        ));
    }
    let Some(exp) = state.expected.pop_front() else {
        return Err(format!("unexpected request {got}"));
    };
    check_body(&exp.body, request).map_err(|why| format!("body mismatch for {got}: {why}"))?;
    Ok(exp.response)
}

fn check_body(matcher: &BodyMatcher, request: &RecordedRequest) -> Result<(), String> {
    let parse = || -> Result<Value, String> {
        serde_json::from_slice(&request.body)
            .map_err(|e| format!("body is not JSON ({e}): {}", request.body_text()))
    };
    match matcher {
        BodyMatcher::Any => Ok(()),
        BodyMatcher::Empty if request.body.is_empty() => Ok(()),
        BodyMatcher::Empty => Err(format!(
            "expected an empty body, got: {}",
            request.body_text()
        )),
        BodyMatcher::Json(expected) => {
            let actual = parse()?;
            if &actual == expected {
                Ok(())
            } else {
                Err(format!(
                    "\n  expected: {}\n  actual:   {}",
                    compact(expected),
                    compact(&actual)
                ))
            }
        }
        BodyMatcher::JsonContains(expected) => {
            let actual = parse()?;
            if contains(&actual, expected) {
                Ok(())
            } else {
                Err(format!(
                    "\n  expected to contain: {}\n  actual:              {}",
                    compact(expected),
                    compact(&actual)
                ))
            }
        }
    }
}

fn compact(v: &Value) -> String {
    v.to_string()
}

/// `actual` contains every field of `expected` (objects recursively; other values equal).
fn contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(a), Value::Object(e)) => e
            .iter()
            .all(|(k, ev)| a.get(k).is_some_and(|av| contains(av, ev))),
        _ => actual == expected,
    }
}

fn plain_response(status: u16, body: &str) -> Response<Body> {
    let mut response = Response::new(body::full(body.as_bytes().to_vec()));
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    response
}

async fn respond(r: MockResponse) -> Result<Response<Body>, Disconnect> {
    if !r.delay.is_zero() {
        tokio::time::sleep(r.delay).await;
    }
    if r.disconnect {
        return Err(Disconnect);
    }
    let body = match (r.body, r.abort) {
        (ResponseBody::Full(bytes), false) => body::full(bytes),
        (ResponseBody::Full(bytes), true) => chunked(vec![bytes], Duration::ZERO, true),
        (ResponseBody::Chunks { chunks, delay }, abort) => chunked(chunks, delay, abort),
        (ResponseBody::Paused(chunks), abort) => chunks.body(abort),
    };
    let mut response = Response::new(body);
    *response.status_mut() =
        StatusCode::from_u16(r.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in r.headers {
        if let (Ok(n), Ok(v)) = (
            hyper::header::HeaderName::from_bytes(name.as_bytes()),
            hyper::header::HeaderValue::from_str(&value),
        ) {
            response.headers_mut().append(n, v);
        }
    }
    Ok(response)
}

/// A streamed body: each chunk after `delay`; with `abort` the stream ends with an error, so
/// hyper breaks the connection instead of finishing the chunked encoding. The error comes a
/// little later than the last chunk so that hyper has flushed the headers and the data already.
fn chunked(chunks: Vec<Vec<u8>>, delay: Duration, abort: bool) -> Body {
    const ABORT_PAUSE: Duration = Duration::from_millis(30);
    let items = chunks
        .into_iter()
        .map(|c| (delay, Ok(c)))
        .chain(abort.then(|| {
            (
                delay.max(ABORT_PAUSE),
                Err(std::io::Error::other("mock: connection aborted")),
            )
        }))
        .collect::<VecDeque<(Duration, Result<Vec<u8>, std::io::Error>)>>();
    let s = stream::unfold(items, |mut items| async move {
        let (pause, item) = items.pop_front()?;
        if !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
        Some((item.map(|b| Frame::data(Bytes::from(b))), items))
    });
    BodyExt::boxed(StreamBody::new(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use serde_json::json;
    use std::time::Instant;

    fn client() -> reqwest::Client {
        reqwest::Client::new()
    }

    #[tokio::test]
    async fn answers_in_order_and_records_requests() {
        let server = MockServer::start();
        server
            .expect_request(
                Expectation::post("/a")
                    .json_body(json!({"x": 1}))
                    .respond(MockResponse::json(201, &json!({"ok": true}))),
            )
            .expect_request(Expectation::get("/b?limit=2").respond(MockResponse::empty(204)));
        let r = client()
            .post(format!("{}/a", server.url()))
            .header("authorization", "Bearer test")
            .json(&json!({"x": 1}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
        assert_eq!(r.json::<Value>().await.unwrap(), json!({"ok": true}));
        let r = client()
            .get(format!("{}/b?limit=2", server.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 204);
        server.verify();
        let got = server.received();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].header("Authorization"), Some("Bearer test"));
        assert_eq!(got[0].json(), json!({"x": 1}));
        assert_eq!(got[1].path, "/b?limit=2");
    }

    #[tokio::test]
    async fn unexpected_request_fails_verification() {
        let server = MockServer::start();
        let r = client()
            .get(format!("{}/nope", server.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 500);
        let err = server.try_verify().unwrap_err();
        assert!(err.contains("unexpected request GET /nope"), "{err}");

        let server = MockServer::start();
        server.expect_request(Expectation::get("/right"));
        let r = client()
            .get(format!("{}/wrong", server.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 500);
        let err = server.try_verify().unwrap_err();
        assert!(
            err.contains("unexpected request GET /wrong: expected GET /right"),
            "{err}"
        );
        assert!(err.contains("was not received: GET /right"), "{err}");
    }

    #[tokio::test]
    async fn body_mismatch_is_described() {
        let server = MockServer::start();
        server.expect_request(Expectation::post("/m").json_body(json!({"role": "tool"})));
        let r = client()
            .post(format!("{}/m", server.url()))
            .json(&json!({"role": "user"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 500);
        let err = server.try_verify().unwrap_err();
        assert!(err.contains("body mismatch for POST /m"), "{err}");
        assert!(err.contains(r#"expected: {"role":"tool"}"#), "{err}");
        assert!(err.contains(r#"actual:   {"role":"user"}"#), "{err}");
    }

    #[tokio::test]
    async fn partial_body_matcher() {
        let server = MockServer::start();
        server
            .expect_request(Expectation::post("/p").json_body_contains(json!({"a": {"b": 1}})))
            .expect_request(Expectation::post("/p").json_body_contains(json!({"a": {"b": 2}})))
            .expect_request(Expectation::post("/e").empty_body());
        let body = json!({"a": {"b": 1, "c": 2}, "d": 3});
        let ok = client()
            .post(format!("{}/p", server.url()))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        let bad = client()
            .post(format!("{}/p", server.url()))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), 500);
        let ok = client()
            .post(format!("{}/e", server.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
        let err = server.try_verify().unwrap_err();
        assert!(err.contains("expected to contain"), "{err}");
    }

    #[tokio::test]
    async fn sse_is_sent_in_delayed_chunks() {
        let server = MockServer::start();
        server.expect_request(Expectation::post("/s").respond(MockResponse::sse_chunks(
            vec![
                b"data: 1\n\n".to_vec(),
                b"data: 2\n\n".to_vec(),
                b"data: 3\n\n".to_vec(),
            ],
            Duration::from_millis(60),
        )));
        let started = Instant::now();
        let r = client()
            .post(format!("{}/s", server.url()))
            .send()
            .await
            .unwrap();
        assert_eq!(r.headers()["content-type"], "text/event-stream");
        let mut reads = Vec::new();
        let mut body = r.bytes_stream();
        while let Some(chunk) = body.next().await {
            reads.push((started.elapsed(), chunk.unwrap()));
        }
        let all: Vec<u8> = reads.iter().flat_map(|(_, b)| b.to_vec()).collect();
        assert_eq!(all, b"data: 1\n\ndata: 2\n\ndata: 3\n\n");
        assert!(reads.len() >= 2, "arrived in one piece: {reads:?}");
        assert!(reads[0].0 < reads[reads.len() - 1].0);
        assert!(started.elapsed() >= Duration::from_millis(170));
        server.verify();
    }

    #[tokio::test]
    async fn abort_breaks_the_body_and_disconnect_gives_no_response() {
        let server = MockServer::start();
        server
            .expect_request(
                Expectation::post("/s").respond(
                    MockResponse::sse_chunks(vec![b"data: 1\n\n".to_vec()], Duration::ZERO)
                        .abort_after_body(),
                ),
            )
            .expect_request(Expectation::get("/d").respond(MockResponse::disconnect()));
        let r = client()
            .post(format!("{}/s", server.url()))
            .send()
            .await
            .unwrap();
        let mut body = r.bytes_stream();
        let mut saw_error = false;
        while let Some(chunk) = body.next().await {
            if chunk.is_err() {
                saw_error = true;
            }
        }
        assert!(saw_error, "the body should end with an error");
        let r = client().get(format!("{}/d", server.url())).send().await;
        assert!(r.is_err(), "{r:?}");
        server.verify();
    }

    #[tokio::test]
    async fn response_delay_and_headers() {
        let server = MockServer::start();
        server.expect_request(
            Expectation::get("/slow").respond(
                MockResponse::text(429, "slow down")
                    .header("Retry-After", "3")
                    .delay(Duration::from_millis(80)),
            ),
        );
        let started = Instant::now();
        let r = client()
            .get(format!("{}/slow", server.url()))
            .send()
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(80));
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()["retry-after"], "3");
        assert_eq!(r.text().await.unwrap(), "slow down");
        server.verify();
    }

    #[test]
    #[should_panic(expected = "expected request was not received: GET /never")]
    fn drop_without_verify_fails_the_test() {
        let server = MockServer::start();
        server.expect_request(Expectation::get("/never"));
    }
}
