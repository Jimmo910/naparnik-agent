//! The events of the Windows console, with a wait that surely ends.
//!
//! crossterm's `EventStream` waits for input in a thread of its own without a limit. Dropping the stream
//! wakes that wait through a semaphore every other poll of the process shares: when another poll takes the
//! wake, the thread waits on and takes the first record of the program that has the console by then, the
//! external editor. Here the thread waits in short steps, and dropping [`Events`] waits for its end.

use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use crossterm::event::{Event, poll, read};
use tokio::sync::Notify;

/// One step of the wait, and so the longest time that dropping [`Events`] takes. Input ends a step at once.
const STEP: Duration = Duration::from_millis(50);

/// The events of the console, as `EventStream` gives them on the other systems.
pub(super) struct Events {
    /// Each message asks the thread to wait for input once; without the sender the thread ends.
    asks: Option<Sender<()>>,
    /// The thread was asked, and its answer has not been seen yet.
    asked: bool,
    ready: Arc<Notify>,
    thread: Option<JoinHandle<()>>,
}

impl Events {
    pub(super) fn new() -> Self {
        let (asks, asked) = channel();
        let ready = Arc::new(Notify::new());
        let told = Arc::clone(&ready);
        let thread = std::thread::spawn(move || wait_when_asked(&asked, &told));
        Self {
            asks: Some(asks),
            asked: false,
            ready,
            thread: Some(thread),
        }
    }

    /// The next event. Cancel-safe: nothing is awaited after an event is read, and what the thread found
    /// stays in crossterm's queue, also for the next `Events`.
    pub(super) async fn next(&mut self) -> Option<io::Result<Event>> {
        loop {
            match poll(Duration::ZERO) {
                Ok(true) => return Some(read()),
                Ok(false) => {}
                Err(e) => return Some(Err(e)),
            }
            if !self.asked {
                self.asks.as_ref()?.send(()).ok()?;
                self.asked = true;
            }
            self.ready.notified().await;
            self.asked = false;
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.asks = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The thread: an error ends a wait too, the reader meets it in its own poll.
fn wait_when_asked(asks: &Receiver<()>, ready: &Notify) {
    while asks.recv().is_ok() {
        while matches!(poll(STEP), Ok(false)) {
            if asks.try_recv() == Err(TryRecvError::Disconnected) {
                return;
            }
        }
        ready.notify_one();
    }
}
