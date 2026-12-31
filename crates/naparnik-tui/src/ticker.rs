//! The event loop's tick ([`crate::terminal::TICK`]) from a thread of its own, not from a timer of
//! the async runtime.
//!
//! The program runs the TUI's loop as the `block_on` future of a multi-thread tokio runtime. Its
//! timers fire only while some worker thread polls the runtime's time driver, and only a worker
//! with nothing to do does that: a worker woken from the driver to run a task that then blocks
//! its thread (a synchronous file or process call, a page fault on a loaded disk) leaves the
//! driver alone while the other idle workers sleep, so every timer of the runtime stops until it
//! is done. Keys still reach the loop then (crossterm's reader thread wakes it directly), but the
//! app's clock stood still: the spinner froze and an approval answer, which is sent by the next
//! tick once no key follows it ([`crate::app::ANSWER_GAP`]), was not sent for 20 s (macOS pty
//! smoke under load). A plain thread that sleeps and sends the time through a channel wakes the
//! loop without the driver.

use std::io;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// The ticks of one run of the loop; the thread ends at its first tick after this is dropped.
pub(crate) struct Ticker {
    rx: UnboundedReceiver<Instant>,
}

impl Ticker {
    /// Starts the thread: every `period` it sends the time (`now`).
    pub(crate) fn start(period: Duration, now: fn() -> Instant) -> io::Result<Self> {
        let (tx, rx) = unbounded_channel();
        std::thread::Builder::new()
            .name("naparnik-tick".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(period);
                    if tx.send(now()).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { rx })
    }

    /// The next tick: the latest of the ticks waiting (a loop that was busy gets one tick, not a
    /// burst). `None` once the thread is gone. Cancel-safe (nothing is awaited after a tick is
    /// taken).
    pub(crate) async fn next(&mut self) -> Option<Instant> {
        let mut at = self.rx.recv().await?;
        while let Ok(later) = self.rx.try_recv() {
            at = later;
        }
        Some(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    /// A oneshot that fires after `wait`, from a plain thread (not a timer of the runtime).
    fn after(wait: Duration) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            let _ = tx.send(());
        });
        rx
    }

    /// The ticks a late reader must find waiting: eight periods after the first one.
    const MISSED: usize = 9;
    /// The longest wait for them: a slow machine only makes it longer.
    const PATIENCE: Duration = Duration::from_secs(10);

    /// Waits until `count` ticks wait in the channel. The ticks themselves are the event: a sleep
    /// also waits for the thread that sends them, and a loaded machine may not run that thread
    /// during it at all, which leaves nothing waiting for the reader.
    fn waiting(ticker: &Ticker, count: usize) {
        let deadline = Instant::now() + PATIENCE;
        while ticker.rx.len() < count {
            assert!(
                Instant::now() < deadline,
                "the ticker did not send {count} ticks"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A ticker must deliver fresh ticks even with the runtime's only worker blocked.
    #[test]
    fn ticks_go_on_while_a_task_blocks_the_runtime_worker() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (started_tx, started) = oneshot::channel();
            let (release, hold) = std::sync::mpsc::channel();
            let blocker = tokio::spawn(async move {
                if started_tx.send(()).is_ok() {
                    let _ = hold.recv();
                }
            });
            started.await.unwrap();
            let mut ticker = Ticker::start(Duration::from_millis(20), Instant::now).unwrap();
            // The deadline itself must not depend on the blocked runtime's timer.
            let observed = tokio::select! {
                result = async { Some((ticker.next().await?, ticker.next().await?)) } => result,
                _ = after(Duration::from_secs(5)) => None,
            };
            let was_blocked = !blocker.is_finished();
            release.send(()).unwrap();
            blocker.await.unwrap();
            assert!(was_blocked);
            assert!(
                matches!(observed, Some((first, second)) if second > first),
                "the ticker did not deliver two fresh ticks while the runtime worker was blocked"
            );
        });
    }

    #[tokio::test]
    async fn a_late_reader_gets_the_latest_tick_once() {
        let period = Duration::from_millis(5);
        let mut ticker = Ticker::start(period, Instant::now).unwrap();
        let first = ticker.next().await.unwrap();
        // The reader is away while these ticks come; they wait for it.
        waiting(&ticker, MISSED);
        let late = ticker.next().await.unwrap();
        // The latest of the ticks that waited, not the first of them: the ticks are a period apart.
        assert!(late.duration_since(first) >= period * (MISSED as u32 - 1));
        // The ticks that waited were taken at once: no tick older than the one taken is left, so
        // the next one is a fresh one.
        while let Ok(left) = ticker.rx.try_recv() {
            assert!(left > late, "a tick that waited is still in the queue");
        }
        let next = ticker.next().await.unwrap();
        assert!(next > late);
    }
}
