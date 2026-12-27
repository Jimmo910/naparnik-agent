//! JSON-RPC 2.0 over lines: one message per line, both ways.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, Read as _, Write};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{Sender, UnboundedSender, channel, unbounded_channel};
use tokio::sync::oneshot;

/// The longest message taken from the client, in bytes.
pub(super) const MAX_LINE: usize = 16 * 1024 * 1024;
/// Most lines of the client waiting to be handled; past it its input is not read.
pub(super) const INPUT_QUEUE: usize = 32;
/// Most lines to the client waiting for the thread that writes them.
const OUTPUT_QUEUE: usize = 256;
/// How long that queue may stay full before the client is taken for gone.
pub(super) const STALL: Duration = Duration::from_secs(10);

pub(super) const PARSE_ERROR: i64 = -32700;
pub(super) const INVALID_REQUEST: i64 = -32600;
pub(super) const METHOD_NOT_FOUND: i64 = -32601;
pub(super) const INVALID_PARAMS: i64 = -32602;
pub(super) const INTERNAL_ERROR: i64 = -32603;
pub(super) const AUTH_REQUIRED: i64 = -32000;
pub(super) const NOT_FOUND: i64 = -32002;

/// The error a request is answered with.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Failure {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl Failure {
    pub(super) fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub(super) fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

/// A line of the client.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Line {
    Text(Vec<u8>),
    /// Longer than the limit; its bytes are dropped.
    TooLong,
}

/// Reads lines of at most `limit` bytes into `lines` until the input ends. Blocking: runs on a
/// thread of its own.
pub(super) fn read_lines(mut input: impl BufRead, limit: usize, lines: &Sender<Line>) {
    let most = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    loop {
        let mut line = Vec::new();
        match input.by_ref().take(most).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let line = if line.len() > limit && !line.ends_with(b"\n") {
            if input.skip_until(b'\n').is_err() {
                return;
            }
            Line::TooLong
        } else {
            Line::Text(line)
        };
        if lines.blocking_send(line).is_err() {
            return;
        }
    }
}

/// The way to the client: lines given to the sender are written in their order by a thread of
/// their own, so a client that does not read stops nothing else. The future must be polled for
/// them to move on. It ends when the client is taken for gone (a write failed, or the queue of the
/// thread stayed full for `stall`) or, after the sender is dropped, when all is written.
pub(super) fn writer(
    mut out: Box<dyn Write + Send>,
    stall: Duration,
) -> (UnboundedSender<String>, impl Future<Output = ()>) {
    let (send, mut queued) = unbounded_channel::<String>();
    let (to_thread, mut lines) = channel::<String>(OUTPUT_QUEUE);
    let (done, written) = oneshot::channel::<()>();
    std::thread::spawn(move || {
        while let Some(line) = lines.blocking_recv() {
            let sent = out.write_all(line.as_bytes()).and_then(|()| out.flush());
            if sent.is_err() {
                return;
            }
        }
        let _ = done.send(());
    });
    let moving = async move {
        loop {
            let line = tokio::select! {
                () = to_thread.closed() => return,
                line = queued.recv() => line,
            };
            let Some(line) = line else { break };
            let taken = tokio::time::timeout(stall, to_thread.send(line)).await;
            if !matches!(taken, Ok(Ok(()))) {
                return;
            }
        }
        drop(to_thread);
        let _ = written.await;
    };
    (send, moving)
}

/// The client: messages to it and its answers to our requests.
pub(super) struct Peer {
    out: UnboundedSender<String>,
    last_id: Cell<u64>,
    waiting: RefCell<HashMap<u64, oneshot::Sender<Value>>>,
}

impl Peer {
    pub(super) fn new(out: UnboundedSender<String>) -> Self {
        Self {
            out,
            last_id: Cell::new(0),
            waiting: RefCell::default(),
        }
    }

    /// Never waits; see [`writer`].
    fn send(&self, message: &Value) {
        // Refused only when the client is taken for gone, and that ends the program.
        let _ = self.out.send(format!("{message}\n"));
    }

    pub(super) fn respond(&self, id: &Value, result: &Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    pub(super) fn fail(&self, id: &Value, failure: &Failure) {
        let mut error = json!({"code": failure.code, "message": failure.message});
        if let Some(data) = &failure.data {
            error["data"] = data.clone();
        }
        self.send(&json!({"jsonrpc": "2.0", "id": id, "error": error}));
    }

    pub(super) fn notify(&self, method: &str, params: &Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Sends a request; its result comes through the receiver (`null` for an error).
    pub(super) fn request(&self, method: &str, params: &Value) -> oneshot::Receiver<Value> {
        let id = self.last_id.get() + 1;
        self.last_id.set(id);
        let (tx, rx) = oneshot::channel();
        let mut waiting = self.waiting.borrow_mut();
        waiting.retain(|_, sender| !sender.is_closed());
        waiting.insert(id, tx);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        rx
    }

    /// The client's answer to one of our requests; an answer nobody waits for is ignored.
    pub(super) fn answered(&self, message: &Value) {
        let id = message["id"].as_u64();
        let waiting = id.and_then(|id| self.waiting.borrow_mut().remove(&id));
        if let Some(waiting) = waiting {
            let _ = waiting.send(message["result"].clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_question_forgets_abandoned_receivers() {
        let (out, _lines) = unbounded_channel();
        let peer = Peer::new(out);
        drop(peer.request("first", &Value::Null));
        let mut second = peer.request("second", &Value::Null);
        assert_eq!(peer.waiting.borrow().len(), 1);
        peer.answered(&json!({"id": 1, "result": "late"}));
        peer.answered(&json!({"id": 2, "result": "current"}));
        assert_eq!(second.try_recv().unwrap(), "current");
    }

    #[tokio::test]
    async fn everything_queued_is_written_in_order() {
        let (read_end, write_end) = std::io::pipe().unwrap();
        let reading = std::thread::spawn(move || std::io::read_to_string(read_end).unwrap());
        let (out, writing) = writer(Box::new(write_end), STALL);
        let lines: String = (0..1000).map(|n| format!("{n}\n")).collect();
        for line in lines.split_inclusive('\n') {
            out.send(line.to_owned()).unwrap();
        }
        drop(out);
        writing.await;
        assert_eq!(reading.join().unwrap(), lines);
    }

    #[test]
    fn lines_are_cut_at_the_limit_and_reading_goes_on() {
        let (tx, mut rx) = channel(8);
        read_lines(&b"1234\n12345\n123456789\nlast"[..], 4, &tx);
        drop(tx);
        let mut lines = Vec::new();
        while let Ok(line) = rx.try_recv() {
            lines.push(line);
        }
        let text = |line: &str| Line::Text(line.as_bytes().to_vec());
        assert_eq!(
            lines,
            [text("1234\n"), Line::TooLong, Line::TooLong, text("last")]
        );
    }
}
