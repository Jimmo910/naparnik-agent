//! A scripted [`Backend`] for engine tests: no HTTP, the answers come from a queue.
//!
//! Calls must arrive in the order of the `expect_*` calls (one queue for all kinds, like
//! [`crate::MockServer`]). Every call is recorded. A call that does not match the next
//! expectation (another kind, or the queue is empty) gets an [`ApiError::Http`] 500 with
//! `error_type: "scripted_mismatch"` and is remembered as a failure; [`ScriptedBackend::verify`]
//! (or dropping the original handle without calling it) fails the test with a readable message.
//!
//! The handle is cheap to clone. Only the handle made by [`ScriptedBackend::new`] verifies on drop;
//! clones (for example the one given to the engine via [`ScriptedBackend::shared`]) do not, so the
//! check runs in the test's own thread, not inside an engine task.
//!
//! A send answer is a [`ScriptedStream`]: SSE bytes decoded at send time with
//! [`SseDecoder`] and [`MessageAssembler::for_outgoing`] for the sent message, exactly as
//! [`naparnik_api::Client`] does, plus options for timing, a broken connection and a hang.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use naparnik_api::{
    ApiError, Budget, CompactStatus, ContextTokens, ConversationParams, DecodeError, EventStream,
    MessageAssembler, OutgoingMessage, Packet, SseDecoder, StreamEvent,
};
use naparnik_core::backend::Backend;

use crate::SseBuilder;

/// The answer to one `send`: SSE bytes and how to deliver them.
#[derive(Debug, Clone)]
pub struct ScriptedStream {
    bytes: Vec<u8>,
    delay: Duration,
    cut_after: Option<usize>,
    hang: bool,
}

impl ScriptedStream {
    /// A stream of these SSE bytes (for example a fixture stream), delivered at once.
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
            delay: Duration::ZERO,
            cut_after: None,
            hang: false,
        }
    }

    /// A stream built with [`SseBuilder`].
    pub fn sse(builder: SseBuilder) -> Self {
        Self::new(builder.into_bytes())
    }

    /// Waits `delay` before each packet.
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Delivers only the first `packets` packets, then ends with [`ApiError::Network`]
    /// (a broken connection). `0` breaks before the first packet.
    pub fn cut_after(mut self, packets: usize) -> Self {
        self.cut_after = Some(packets);
        self
    }

    /// After the last packet the stream neither ends nor yields anything until it is dropped
    /// (for interrupt tests). Ignored when the stream is cut earlier.
    pub fn hang(mut self) -> Self {
        self.hang = true;
        self
    }
}

impl From<SseBuilder> for ScriptedStream {
    fn from(builder: SseBuilder) -> Self {
        Self::sse(builder)
    }
}

/// One recorded call to the backend.
#[derive(Debug, Clone, PartialEq)]
pub enum BackendCall {
    CreateConversation {
        params: ConversationParams,
    },
    Send {
        conversation: String,
        message: OutgoingMessage,
    },
    Budget,
    Compact {
        conversation: String,
        instruction: String,
    },
    ContextTokens {
        conversation: String,
    },
    DeleteConversation {
        conversation: String,
    },
    GetConversation {
        conversation: String,
    },
}

impl BackendCall {
    fn kind(&self) -> Kind {
        match self {
            Self::CreateConversation { .. } => Kind::Create,
            Self::Send { .. } => Kind::Send,
            Self::Budget => Kind::Budget,
            Self::Compact { .. } => Kind::Compact,
            Self::ContextTokens { .. } => Kind::ContextTokens,
            Self::DeleteConversation { .. } => Kind::Delete,
            Self::GetConversation { .. } => Kind::Get,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Create,
    Send,
    Budget,
    Compact,
    ContextTokens,
    Delete,
    Get,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Create => "create_conversation",
            Self::Send => "send",
            Self::Budget => "budget",
            Self::Compact => "compact",
            Self::ContextTokens => "context_tokens",
            Self::Delete => "delete_conversation",
            Self::Get => "get_conversation",
        }
    }
}

#[derive(Debug)]
enum Expected {
    Create(Result<String, ApiError>),
    Send(Result<ScriptedStream, ApiError>),
    Budget(Result<Budget, ApiError>),
    Compact(Result<CompactStatus, ApiError>),
    ContextTokens(Result<ContextTokens, ApiError>),
    Delete(Result<(), ApiError>),
    Get(Result<(), ApiError>),
}

impl Expected {
    fn kind(&self) -> Kind {
        match self {
            Self::Create(_) => Kind::Create,
            Self::Send(_) => Kind::Send,
            Self::Budget(_) => Kind::Budget,
            Self::Compact(_) => Kind::Compact,
            Self::ContextTokens(_) => Kind::ContextTokens,
            Self::Delete(_) => Kind::Delete,
            Self::Get(_) => Kind::Get,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    expected: VecDeque<Expected>,
    standing_budget: Option<Result<Budget, ApiError>>,
    calls: Vec<BackendCall>,
    failures: Vec<String>,
    verified: bool,
}

#[derive(Debug, Default)]
struct Shared {
    state: Mutex<State>,
    open_streams: AtomicUsize,
}

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The scripted backend. See the module docs.
#[derive(Debug)]
pub struct ScriptedBackend {
    shared: Arc<Shared>,
    /// Only the handle from [`ScriptedBackend::new`] verifies on drop.
    original: bool,
}

impl Clone for ScriptedBackend {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            original: false,
        }
    }
}

impl Default for ScriptedBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptedBackend {
    pub fn new() -> Self {
        Self {
            shared: Arc::default(),
            original: true,
        }
    }

    /// A clone as `Arc<dyn Backend>` for the engine; this handle keeps the verification.
    pub fn shared(&self) -> Arc<dyn Backend> {
        Arc::new(self.clone())
    }

    fn push(&self, expected: Expected) -> &Self {
        lock(&self.shared).expected.push_back(expected);
        self
    }

    /// The next call is `create_conversation`; it returns `uuid`.
    pub fn expect_create(&self, uuid: &str) -> &Self {
        self.push(Expected::Create(Ok(uuid.to_owned())))
    }

    /// The next call is `create_conversation`; it fails with `error`.
    pub fn expect_create_err(&self, error: ApiError) -> &Self {
        self.push(Expected::Create(Err(error)))
    }

    /// The next call is `send`; it answers with `stream`.
    pub fn expect_send(&self, stream: impl Into<ScriptedStream>) -> &Self {
        self.push(Expected::Send(Ok(stream.into())))
    }

    /// The next call is `send`; it fails before any stream (an HTTP error, a refused connection).
    pub fn expect_send_err(&self, error: ApiError) -> &Self {
        self.push(Expected::Send(Err(error)))
    }

    /// The next call is `budget`.
    pub fn expect_budget(&self, answer: Result<Budget, ApiError>) -> &Self {
        self.push(Expected::Budget(answer))
    }

    /// Answers every `budget` call that does not meet a scripted `budget` expectation at the head
    /// of the queue, without touching the queue (for tests that do not care about the budget).
    pub fn always_budget(&self, answer: Result<Budget, ApiError>) -> &Self {
        lock(&self.shared).standing_budget = Some(answer);
        self
    }

    /// The next call is `compact`.
    pub fn expect_compact(&self, answer: Result<CompactStatus, ApiError>) -> &Self {
        self.push(Expected::Compact(answer))
    }

    /// The next call is `context_tokens`.
    pub fn expect_context_tokens(&self, answer: Result<ContextTokens, ApiError>) -> &Self {
        self.push(Expected::ContextTokens(answer))
    }

    /// The next call is `delete_conversation`.
    pub fn expect_delete(&self, answer: Result<(), ApiError>) -> &Self {
        self.push(Expected::Delete(answer))
    }

    /// The next call is `get_conversation` (resume checks the conversation exists).
    pub fn expect_get_conversation(&self, answer: Result<(), ApiError>) -> &Self {
        self.push(Expected::Get(answer))
    }

    /// Every `send` so far: `(conversation, message)`, in order (unexpected ones included).
    pub fn sent(&self) -> Vec<(String, OutgoingMessage)> {
        lock(&self.shared)
            .calls
            .iter()
            .filter_map(|c| match c {
                BackendCall::Send {
                    conversation,
                    message,
                } => Some((conversation.clone(), message.clone())),
                _ => None,
            })
            .collect()
    }

    /// Every call so far, in order (unexpected ones included).
    pub fn calls(&self) -> Vec<BackendCall> {
        lock(&self.shared).calls.clone()
    }

    /// How many expectations are still waiting for their call.
    pub fn remaining(&self) -> usize {
        lock(&self.shared).expected.len()
    }

    /// Streams handed out by `send` that have neither ended nor been dropped yet.
    pub fn open_streams(&self) -> usize {
        self.shared.open_streams.load(Ordering::SeqCst)
    }

    /// `Ok` if every expectation was met and nothing unexpected came; otherwise the description.
    pub fn try_verify(&self) -> Result<(), String> {
        let mut state = lock(&self.shared);
        state.verified = true;
        let mut msg = String::new();
        for f in &state.failures {
            let _ = writeln!(msg, "- {f}");
        }
        for e in &state.expected {
            let _ = writeln!(msg, "- expected call was not made: {}", e.kind().name());
        }
        if msg.is_empty() {
            Ok(())
        } else {
            Err(format!("scripted backend: {msg}"))
        }
    }

    /// Panics with the description if [`ScriptedBackend::try_verify`] fails.
    pub fn verify(&self) {
        if let Err(msg) = self.try_verify() {
            panic!("{msg}");
        }
    }

    /// Records `call` and takes the next expectation if it is of the same kind.
    fn take(&self, call: BackendCall) -> Result<Expected, ApiError> {
        let mut state = lock(&self.shared);
        let kind = call.kind();
        let described = describe(&call);
        state.calls.push(call);
        let failure = match state.expected.front() {
            Some(next) if next.kind() == kind => {
                if let Some(e) = state.expected.pop_front() {
                    return Ok(e);
                }
                format!("unexpected call {described}")
            }
            _ if kind == Kind::Budget && state.standing_budget.is_some() => {
                if let Some(answer) = state.standing_budget.clone() {
                    return Ok(Expected::Budget(answer));
                }
                format!("unexpected call {described}")
            }
            Some(next) => format!(
                "unexpected call {described}: expected {}",
                next.kind().name()
            ),
            None => format!("unexpected call {described}: no more calls were expected"),
        };
        state.failures.push(failure.clone());
        Err(ApiError::Http {
            status: 500,
            error_type: Some("scripted_mismatch".to_owned()),
            message: failure,
        })
    }

    fn mismatch(expected: &Expected, kind: Kind) -> ApiError {
        // `take` only returns an expectation of the call's kind.
        ApiError::Http {
            status: 500,
            error_type: Some("scripted_mismatch".to_owned()),
            message: format!(
                "internal: {} expectation for a {} call",
                expected.kind().name(),
                kind.name()
            ),
        }
    }
}

impl Drop for ScriptedBackend {
    fn drop(&mut self) {
        if !self.original {
            return;
        }
        let verified = lock(&self.shared).verified;
        if !verified && !std::thread::panicking() {
            self.verify();
        }
    }
}

fn describe(call: &BackendCall) -> String {
    match call {
        BackendCall::CreateConversation { .. } => "create_conversation".to_owned(),
        BackendCall::Send {
            conversation,
            message,
        } => {
            let body = serde_json::to_string(message).unwrap_or_default();
            format!("send to {conversation}: {body}")
        }
        BackendCall::Budget => "budget".to_owned(),
        BackendCall::Compact { conversation, .. } => format!("compact of {conversation}"),
        BackendCall::ContextTokens { conversation } => {
            format!("context_tokens of {conversation}")
        }
        BackendCall::DeleteConversation { conversation } => {
            format!("delete_conversation of {conversation}")
        }
        BackendCall::GetConversation { conversation } => {
            format!("get_conversation of {conversation}")
        }
    }
}

#[async_trait]
impl Backend for ScriptedBackend {
    async fn create_conversation(&self, params: &ConversationParams) -> Result<String, ApiError> {
        let call = BackendCall::CreateConversation {
            params: params.clone(),
        };
        match self.take(call)? {
            Expected::Create(answer) => answer,
            other => Err(Self::mismatch(&other, Kind::Create)),
        }
    }

    async fn send(
        &self,
        conversation: &str,
        message: &OutgoingMessage,
    ) -> Result<EventStream, ApiError> {
        let call = BackendCall::Send {
            conversation: conversation.to_owned(),
            message: message.clone(),
        };
        match self.take(call)? {
            Expected::Send(answer) => Ok(event_stream(
                answer?,
                MessageAssembler::for_outgoing(message),
                OpenStream::new(Arc::clone(&self.shared)),
            )),
            other => Err(Self::mismatch(&other, Kind::Send)),
        }
    }

    async fn budget(&self) -> Result<Budget, ApiError> {
        match self.take(BackendCall::Budget)? {
            Expected::Budget(answer) => answer,
            other => Err(Self::mismatch(&other, Kind::Budget)),
        }
    }

    async fn compact(
        &self,
        conversation: &str,
        instruction: &str,
    ) -> Result<CompactStatus, ApiError> {
        let call = BackendCall::Compact {
            conversation: conversation.to_owned(),
            instruction: instruction.to_owned(),
        };
        match self.take(call)? {
            Expected::Compact(answer) => answer,
            other => Err(Self::mismatch(&other, Kind::Compact)),
        }
    }

    async fn context_tokens(&self, conversation: &str) -> Result<ContextTokens, ApiError> {
        let call = BackendCall::ContextTokens {
            conversation: conversation.to_owned(),
        };
        match self.take(call)? {
            Expected::ContextTokens(answer) => answer,
            other => Err(Self::mismatch(&other, Kind::ContextTokens)),
        }
    }

    async fn delete_conversation(&self, conversation: &str) -> Result<(), ApiError> {
        let call = BackendCall::DeleteConversation {
            conversation: conversation.to_owned(),
        };
        match self.take(call)? {
            Expected::Delete(answer) => answer,
            other => Err(Self::mismatch(&other, Kind::Delete)),
        }
    }

    async fn get_conversation(&self, conversation: &str) -> Result<(), ApiError> {
        let call = BackendCall::GetConversation {
            conversation: conversation.to_owned(),
        };
        match self.take(call)? {
            Expected::Get(answer) => answer,
            other => Err(Self::mismatch(&other, Kind::Get)),
        }
    }
}

/// Counts a stream as open from `send` until it ends or is dropped.
#[derive(Debug)]
struct OpenStream(Arc<Shared>);

impl OpenStream {
    fn new(shared: Arc<Shared>) -> Self {
        shared.open_streams.fetch_add(1, Ordering::SeqCst);
        Self(shared)
    }
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        self.0.open_streams.fetch_sub(1, Ordering::SeqCst);
    }
}

struct StreamState {
    packets: VecDeque<Result<Packet, DecodeError>>,
    assembler: MessageAssembler,
    pending: VecDeque<Result<StreamEvent, ApiError>>,
    delay: Duration,
    cut_after: Option<usize>,
    hang: bool,
    delivered: usize,
    done: bool,
    _open: OpenStream,
}

impl StreamState {
    /// Same rules as the client's stream: an error packet ends the stream with
    /// [`ApiError::Stream`]; an undecodable packet is reported and skipped.
    fn push_packet(&mut self, packet: Result<Packet, DecodeError>) {
        match packet {
            Ok(packet) => {
                for event in self.assembler.feed(&packet) {
                    if let StreamEvent::StreamError {
                        error_type,
                        message,
                    } = event
                    {
                        self.pending.push_back(Err(ApiError::Stream {
                            error_type,
                            message,
                        }));
                        self.done = true;
                        return;
                    }
                    self.pending.push_back(Ok(event));
                }
            }
            Err(e) => self.pending.push_back(Err(e.into())),
        }
    }
}

#[expect(clippy::needless_pass_by_value)] // gates: existing offender
fn event_stream(
    script: ScriptedStream,
    assembler: MessageAssembler,
    open: OpenStream,
) -> EventStream {
    let mut decoder = SseDecoder::new();
    let mut packets: VecDeque<_> = decoder.feed(&script.bytes).into();
    packets.extend(decoder.finish());
    let state = StreamState {
        packets,
        assembler,
        pending: VecDeque::new(),
        delay: script.delay,
        cut_after: script.cut_after,
        hang: script.hang,
        delivered: 0,
        done: false,
        _open: open,
    };
    Box::pin(futures_util::stream::unfold(state, |mut st| async move {
        loop {
            if let Some(item) = st.pending.pop_front() {
                return Some((item, st));
            }
            if st.done {
                return None;
            }
            if st.cut_after == Some(st.delivered) {
                st.done = true;
                st.pending.push_back(Err(ApiError::Network {
                    message: format!("scripted: connection cut after {} packet(s)", st.delivered),
                }));
                continue;
            }
            match st.packets.pop_front() {
                Some(packet) => {
                    if !st.delay.is_zero() {
                        tokio::time::sleep(st.delay).await;
                    }
                    st.delivered += 1;
                    st.push_packet(packet);
                }
                None => {
                    if st.hang {
                        futures_util::future::pending::<()>().await;
                    }
                    if st.assembler.unfinished_message().is_some() {
                        st.pending.push_back(Err(ApiError::Network {
                            message: "scripted: the stream ended inside a message".to_owned(),
                        }));
                    }
                    st.done = true;
                }
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use futures_util::StreamExt;
    use naparnik_api::{ErrorKind, ToolContent, ToolStatus};
    use std::time::Instant;

    async fn collect(stream: EventStream) -> Vec<Result<StreamEvent, ApiError>> {
        stream.collect().await
    }

    fn decode_directly(bytes: &[u8], mut asm: MessageAssembler) -> Vec<StreamEvent> {
        let mut decoder = SseDecoder::new();
        let mut packets = decoder.feed(bytes);
        packets.extend(decoder.finish());
        packets
            .into_iter()
            .flat_map(|p| asm.feed(&p.unwrap()))
            .collect()
    }

    fn user(text: &str) -> OutgoingMessage {
        OutgoingMessage::user(None, text, Vec::new())
    }

    #[tokio::test]
    async fn records_calls_and_answers_in_order() {
        let backend = ScriptedBackend::new();
        backend
            .expect_create("conv-1")
            .expect_send(SseBuilder::answer("u1", "a1", "Привет!"))
            .expect_budget(Err(ApiError::Network {
                message: "down".into(),
            }))
            .expect_context_tokens(Ok(ContextTokens {
                token_count: 10,
                max_context_length: 100,
            }))
            .expect_compact(Ok(CompactStatus::Finished))
            .expect_delete(Ok(()));
        let b = backend.shared();
        let params = ConversationParams::default();
        assert_eq!(b.create_conversation(&params).await.unwrap(), "conv-1");
        let msg = user("вопрос");
        let events = collect(b.send("conv-1", &msg).await.unwrap()).await;
        let last = events.last().unwrap().as_ref().unwrap();
        assert!(
            matches!(last, StreamEvent::AssistantMessage(m) if m.text == "Привет!"),
            "{last:?}"
        );
        assert_eq!(b.budget().await.unwrap_err().kind(), ErrorKind::Network);
        assert_eq!(b.context_tokens("conv-1").await.unwrap().token_count, 10);
        assert_eq!(
            b.compact("conv-1", "сожми").await.unwrap(),
            CompactStatus::Finished
        );
        b.delete_conversation("conv-1").await.unwrap();
        backend.verify();
        assert_eq!(backend.sent(), vec![("conv-1".to_owned(), msg.clone())]);
        assert_eq!(
            backend.calls(),
            vec![
                BackendCall::CreateConversation { params },
                BackendCall::Send {
                    conversation: "conv-1".into(),
                    message: msg
                },
                BackendCall::Budget,
                BackendCall::ContextTokens {
                    conversation: "conv-1".into()
                },
                BackendCall::Compact {
                    conversation: "conv-1".into(),
                    instruction: "сожми".into()
                },
                BackendCall::DeleteConversation {
                    conversation: "conv-1".into()
                },
            ]
        );
    }

    #[tokio::test]
    async fn scripted_errors_are_returned() {
        let backend = ScriptedBackend::new();
        let conflict = ApiError::Http {
            status: 409,
            error_type: Some("conflict".into()),
            message: "busy".into(),
        };
        backend
            .expect_create_err(ApiError::Network {
                message: "refused".into(),
            })
            .expect_send_err(conflict.clone());
        let b = backend.shared();
        assert_eq!(
            b.create_conversation(&ConversationParams::default())
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Network
        );
        match b.send("c", &user("x")).await {
            Err(e) => assert_eq!(e, conflict),
            Ok(_) => panic!("send should fail"),
        }
        assert_eq!(backend.open_streams(), 0);
        backend.verify();
        assert_eq!(backend.sent().len(), 1, "a failed send is still recorded");
    }

    #[tokio::test]
    async fn unexpected_call_fails_the_caller_and_verification() {
        let backend = ScriptedBackend::new();
        let b = backend.shared();
        let err = b.budget().await.unwrap_err();
        assert_eq!(err.error_type(), Some("scripted_mismatch"));
        let msg = backend.try_verify().unwrap_err();
        assert!(
            msg.contains("unexpected call budget: no more calls were expected"),
            "{msg}"
        );

        let backend = ScriptedBackend::new();
        backend.expect_create("c");
        let b = backend.shared();
        let err = match b.send("c", &user("привет")).await {
            Err(e) => e,
            Ok(_) => panic!("send should fail"),
        };
        assert_eq!(err.status(), Some(500));
        let msg = backend.try_verify().unwrap_err();
        assert!(msg.contains("unexpected call send to c: "), "{msg}");
        assert!(msg.contains("привет"), "the message body is shown: {msg}");
        assert!(msg.contains("expected create_conversation"), "{msg}");
        assert!(
            msg.contains("expected call was not made: create_conversation"),
            "{msg}"
        );
        assert_eq!(backend.sent().len(), 1);
    }

    #[test]
    #[should_panic(expected = "expected call was not made: send")]
    fn drop_of_the_original_without_verify_fails_the_test() {
        let backend = ScriptedBackend::new();
        backend.expect_send(ScriptedStream::new(Vec::new()));
    }

    #[test]
    fn dropping_a_clone_does_not_verify() {
        let backend = ScriptedBackend::new();
        backend.expect_send(ScriptedStream::new(Vec::new()));
        drop(backend.shared());
        drop(backend.clone());
        assert_eq!(backend.remaining(), 1);
        assert!(backend.try_verify().is_err());
    }

    #[tokio::test]
    async fn standing_budget_answers_outside_the_queue() {
        let backend = ScriptedBackend::new();
        backend
            .always_budget(Ok(Budget {
                limits: Default::default(),
            }))
            .expect_create("c");
        let b = backend.shared();
        b.budget().await.unwrap();
        assert_eq!(
            b.create_conversation(&Default::default()).await.unwrap(),
            "c"
        );
        b.budget().await.unwrap();
        backend.verify();
        assert_eq!(backend.calls().len(), 3);
    }

    #[tokio::test]
    async fn typo_fix_replay_matches_direct_decoding() {
        let backend = ScriptedBackend::new();
        for s in fixtures::typo_fix::STREAMS {
            backend.expect_send(ScriptedStream::new(s));
        }
        let b = backend.shared();
        let mut parent: Option<String> = None;
        for (i, bytes) in fixtures::typo_fix::STREAMS.iter().enumerate() {
            let msg = match &parent {
                None => user("исправь опечатку"),
                Some(p) => OutgoingMessage::tool_results(
                    p.clone(),
                    vec![ToolContent {
                        tool_call_id: "x".into(),
                        status: ToolStatus::Ok,
                        content: Some("ok".into()),
                    }],
                ),
            };
            let got: Vec<StreamEvent> = collect(b.send("c", &msg).await.unwrap())
                .await
                .into_iter()
                .map(Result::unwrap)
                .collect();
            let want = decode_directly(bytes, MessageAssembler::new());
            assert_eq!(got, want, "stream {}", i + 1);
            parent = got.iter().find_map(|e| match e {
                StreamEvent::AssistantMessage(m) => Some(m.uuid.clone()),
                _ => None,
            });
        }
        backend.verify();
        assert_eq!(backend.sent().len(), 6);
    }

    #[tokio::test]
    async fn the_assembler_knows_the_accepted_calls_of_the_sent_message() {
        let [first, second] = fixtures::server_tool::STREAMS;
        let calls = decode_directly(first, MessageAssembler::new());
        let (assistant, call_id) = calls
            .iter()
            .find_map(|e| match e {
                StreamEvent::AssistantMessage(m) => {
                    Some((m.uuid.clone(), m.tool_calls[0].id.clone()))
                }
                _ => None,
            })
            .unwrap();
        let backend = ScriptedBackend::new();
        backend.expect_send(ScriptedStream::new(second));
        let accepted = OutgoingMessage::tool_results(
            assistant,
            vec![ToolContent {
                tool_call_id: call_id.clone(),
                status: ToolStatus::Accepted,
                content: None,
            }],
        );
        let events = collect(backend.shared().send("c", &accepted).await.unwrap()).await;
        let result = events.iter().find_map(|e| match e {
            Ok(StreamEvent::ToolMessage { tool_call_id, .. }) => tool_call_id.clone(),
            _ => None,
        });
        assert_eq!(result, Some(call_id));
        backend.verify();
    }

    #[tokio::test]
    async fn cut_after_breaks_the_connection() {
        let backend = ScriptedBackend::new();
        let sse = SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .text("a1", "Нач")
            .assistant_final("a1", "u1", "Начало", &[], "stop", Some("ало"));
        backend.expect_send(ScriptedStream::sse(sse).cut_after(3));
        let events = collect(backend.shared().send("c", &user("x")).await.unwrap()).await;
        let kinds: Vec<String> = events
            .iter()
            .map(|e| match e {
                Ok(StreamEvent::Echo { .. }) => "echo".to_owned(),
                Ok(StreamEvent::AssistantStarted { .. }) => "start".to_owned(),
                Ok(StreamEvent::TextDelta { text, .. }) => format!("text {text}"),
                Ok(other) => format!("{other:?}"),
                Err(e) => format!("err {:?}", e.kind()),
            })
            .collect();
        assert_eq!(kinds, ["echo", "start", "text Нач", "err Network"]);
        assert_eq!(backend.open_streams(), 0);
        backend.verify();
    }

    #[tokio::test]
    async fn stream_error_packet_and_unfinished_end_are_errors() {
        let backend = ScriptedBackend::new();
        backend
            .expect_send(
                SseBuilder::new()
                    .user_echo("u1", None)
                    .error("llm", "boom")
                    .user_echo("ignored", None),
            )
            .expect_send(
                SseBuilder::new()
                    .user_echo("u2", None)
                    .assistant_start("a2", "u2"),
            );
        let b = backend.shared();
        let events = collect(b.send("c", &user("1")).await.unwrap()).await;
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[1],
            Err(ApiError::Stream {
                error_type: Some("llm".into()),
                message: "boom".into()
            })
        );
        let events = collect(b.send("c", &user("2")).await.unwrap()).await;
        assert!(
            matches!(events.last(), Some(Err(ApiError::Network { .. }))),
            "{events:?}"
        );
        backend.verify();
    }

    #[tokio::test]
    async fn hang_waits_until_dropped() {
        let backend = ScriptedBackend::new();
        let sse = SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .text("a1", "думаю");
        backend.expect_send(ScriptedStream::sse(sse).hang());
        let mut stream = backend.shared().send("c", &user("x")).await.unwrap();
        for _ in 0..3 {
            assert!(stream.next().await.unwrap().is_ok());
        }
        assert_eq!(backend.open_streams(), 1);
        let next = tokio::time::timeout(Duration::from_millis(200), stream.next()).await;
        assert!(next.is_err(), "the stream should hang, got {next:?}");
        drop(stream);
        assert_eq!(backend.open_streams(), 0);
        backend.verify();
    }

    #[tokio::test]
    async fn delay_is_applied_before_each_packet() {
        let backend = ScriptedBackend::new();
        backend.expect_send(
            ScriptedStream::sse(SseBuilder::answer("u1", "a1", "Привет!"))
                .delay(Duration::from_millis(40)),
        );
        let started = Instant::now();
        let events = collect(backend.shared().send("c", &user("x")).await.unwrap()).await;
        assert!(events.iter().all(Result::is_ok));
        assert!(
            started.elapsed() >= Duration::from_millis(160),
            "4 packets x 40 ms, took {:?}",
            started.elapsed()
        );
        backend.verify();
    }
}
