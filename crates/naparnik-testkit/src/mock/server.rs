//! Response timing and optional bounded shutdown of the mock's admitted connection tasks.

use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Barrier, oneshot, watch};
use tokio::task::JoinSet;

use super::{MockResponse, MockServer, State, handle};

impl MockResponse {
    /// Wait for all requests sharing this barrier before starting any response delay.
    pub fn together(mut self, barrier: &Arc<Barrier>) -> Self {
        self.barrier = Some(Arc::clone(barrier));
        self
    }

    /// Waits before sending the status line and headers.
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub(super) async fn wait_to_respond(&self) {
        if let Some(barrier) = &self.barrier {
            barrier.wait().await;
        }
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
    }
}

type DrainResult = Result<(), &'static str>;

#[derive(Debug)]
pub(super) struct Control {
    sender: oneshot::Sender<Shutdown>,
    tracked: bool,
}

impl Control {
    pub(super) fn new(sender: oneshot::Sender<Shutdown>, tracked: bool) -> Self {
        Self { sender, tracked }
    }

    pub(super) fn stop(self) {
        let _ = self.sender.send(Shutdown::Immediate);
    }
}

#[derive(Debug)]
pub(super) enum Shutdown {
    Immediate,
    Drain(DrainRequest),
}

#[derive(Debug)]
pub(super) struct DrainRequest {
    wait: Duration,
    finished: mpsc::Sender<DrainResult>,
    fenced: watch::Sender<bool>,
}

pub(super) struct Completed {
    finished: mpsc::Sender<DrainResult>,
    result: DrainResult,
}

impl Completed {
    pub(super) fn report(self) {
        let _ = self.finished.send(self.result);
    }
}

struct DrainWait {
    wait: Duration,
    finished: mpsc::Receiver<DrainResult>,
    thread: Option<JoinHandle<()>>,
    fenced: watch::Receiver<bool>,
}

impl DrainWait {
    fn finish(self) -> DrainResult {
        self.finished
            .recv_timeout(self.wait)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => "drain deadline",
                mpsc::RecvTimeoutError::Disconnected => "drain worker lost",
            })??;
        if !*self.fenced.borrow() {
            return Err("drain admission not fenced");
        }
        // The result is sent after all admitted actors have been joined and the
        // runtime dropped. Never wait for the remaining OS thread wrapper.
        drop(self.thread);
        Ok(())
    }
}

impl MockServer {
    /// Start a fixture whose admitted HTTP connections can be drained. Ordinary Drop
    /// still closes the listener and stops the runtime without a drain.
    pub fn start_draining() -> Self {
        Self::start_mode(true)
    }

    /// Stop admission and wait, within the given bound, for already admitted HTTP actors.
    /// Drop all client handles/futures first. A timeout or worker failure is an error.
    /// This does not observe unadmitted kernel sockets or raw TCP transmissions.
    ///
    /// # Errors
    /// Returns a fixed diagnostic category when tracking, the worker, or the drain fails.
    pub fn drain_connections(&mut self, wait: Duration) -> Result<(), &'static str> {
        self.begin_drain(wait)?.finish()
    }

    fn begin_drain(&mut self, wait: Duration) -> Result<DrainWait, &'static str> {
        if !self
            .shutdown
            .as_ref()
            .is_some_and(|control| control.tracked)
        {
            return Err("connection tracking unavailable");
        }
        let control = self.shutdown.take().ok_or("listener unavailable")?;
        let thread = self.thread.take();
        let (finished, result) = mpsc::channel();
        let (fenced, fence) = watch::channel(false);
        control
            .sender
            .send(Shutdown::Drain(DrainRequest {
                wait,
                finished,
                fenced,
            }))
            .map_err(|_| "drain worker lost")?;
        Ok(DrainWait {
            wait,
            finished: result,
            thread,
            fenced: fence,
        })
    }
}

pub(super) async fn connection(stream: TcpStream, state: Arc<Mutex<State>>) {
    let service = service_fn(move |req| handle(Arc::clone(&state), req));
    // Canned disconnect and body errors belong to the test's transport scenario.
    let _ = http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

pub(super) async fn serve_tracked(
    listener: TcpListener,
    state: Arc<Mutex<State>>,
    mut shutdown: oneshot::Receiver<Shutdown>,
) -> Option<Completed> {
    let mut actors = JoinSet::new();
    let mut worker_lost = false;
    let mut listener_failed = false;
    let stop = loop {
        tokio::select! {
            biased;
            stop = &mut shutdown => break stop.ok()?,
            joined = actors.join_next(), if !actors.is_empty() => {
                worker_lost |= joined.is_some_and(|result| result.is_err());
            }
            accepted = listener.accept(), if !listener_failed => {
                if let Ok((stream, _)) = accepted {
                    actors.spawn(connection(stream, Arc::clone(&state)));
                } else {
                    listener_failed = true;
                }
            }
        }
    };
    drop(listener);
    let Shutdown::Drain(request) = stop else {
        return None;
    };
    let _ = request.fenced.send_replace(true);
    let live = actors.len();
    let result = tokio::time::timeout(request.wait, async {
        let mut joined_count = 0;
        while let Some(joined) = actors.join_next().await {
            joined_count += 1;
            worker_lost |= joined.is_err();
        }
        if worker_lost || joined_count != live {
            Err("connection worker lost")
        } else if listener_failed {
            Err("listener accept failed")
        } else {
            Ok(())
        }
    })
    .await
    .unwrap_or(Err("drain deadline"));
    Some(Completed {
        finished: request.finished,
        result,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{self, BufRead, BufReader, Write};
    use std::net::TcpStream as BlockingStream;

    use super::*;
    use crate::{Expectation, MockResponse};

    const WAIT: Duration = Duration::from_secs(5);

    fn read_status(socket: &mut BufReader<BlockingStream>) -> io::Result<u16> {
        let mut line = String::new();
        socket.read_line(&mut line)?;
        let status = line
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|item| item.parse().ok())
            .ok_or_else(|| io::Error::other("mock status missing"))?;
        loop {
            line.clear();
            if socket.read_line(&mut line)? == 0 || line == "\r\n" {
                return Ok(status);
            }
        }
    }

    fn accepted_socket(server: &MockServer) -> io::Result<BufReader<BlockingStream>> {
        server.expect_request(Expectation::get("/ready").respond(MockResponse::empty(204)));
        let socket = BlockingStream::connect_timeout(&server.addr, WAIT)?;
        socket.set_read_timeout(Some(WAIT))?;
        socket.set_write_timeout(Some(WAIT))?;
        let mut socket = BufReader::new(socket);
        socket
            .get_mut()
            .write_all(b"GET /ready HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
        assert_eq!(read_status(&mut socket)?, 204);
        Ok(socket)
    }

    #[test]
    fn idle_tracked_listener_drains() {
        let mut server = MockServer::start_draining();
        let drained = server.drain_connections(WAIT);
        let verified = server.try_verify().is_ok();
        assert_eq!(drained, Ok(()));
        assert!(verified);
    }

    #[tokio::test]
    async fn registered_connection_can_finish_its_receipt_after_the_admission_fence() {
        for expected in [true, false] {
            let mut server = MockServer::start_draining();
            let mut socket = accepted_socket(&server).unwrap();
            if expected {
                server.expect_request(Expectation::post("/late").respond(MockResponse::empty(204)));
            }
            socket
                .get_mut()
                .write_all(
                    b"POST /late HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            let early_count = server.received().len();
            let mut drain = server.begin_drain(WAIT).unwrap();
            let fence = tokio::time::timeout(WAIT, drain.fenced.wait_for(|&fenced| fenced)).await;
            assert!(fence.is_ok_and(|result| result.is_ok()));
            socket.get_mut().write_all(b"x").unwrap();
            let status = read_status(&mut socket);
            drop(socket);
            let drained = drain.finish();
            let verified = server.try_verify().is_ok();
            assert_eq!(drained, Ok(()));
            assert_eq!(early_count, 1);
            assert_eq!(server.received().len(), 2);
            assert_eq!(verified, expected);
            assert_eq!(status.unwrap(), if expected { 204 } else { 500 });
        }
    }

    #[test]
    fn a_held_registered_connection_fails_the_bounded_drain() {
        let mut server = MockServer::start_draining();
        let socket = accepted_socket(&server).unwrap();
        let drained = server.drain_connections(Duration::from_millis(100));
        let verified = server.try_verify().is_ok();
        assert_eq!(drained, Err("drain deadline"));
        assert!(verified);
        drop(socket);
    }
}
