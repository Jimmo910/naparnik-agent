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

    /// A reader that was away gets one tick: the latest of those that waited for it.
    #[tokio::test]
    async fn a_late_reader_gets_the_latest_tick_once() {
        // The ticks come from here, not from a thread: a test that waits for a thread to send them
        // waits for the scheduler as well, and the thread that sends them in the program is
        // checked by `ticks_go_on_while_a_task_blocks_the_runtime_worker`.
        let (tx, rx) = unbounded_channel();
        let mut ticker = Ticker { rx };
        let start = Instant::now();
        let at = |millis: u64| start + Duration::from_millis(millis);
        // The ticks that came while the loop was busy wait for it.
        for millis in [0, 5, 10, 15, 20] {
            tx.send(at(millis)).unwrap();
        }
        // One tick, and it is the latest of them, not the first that waited.
        assert_eq!(ticker.next().await, Some(at(20)));
        assert!(
            ticker.rx.is_empty(),
            "the ticks that waited are still there"
        );
        // A tick that comes later is delivered once, and nothing waits behind it.
        tx.send(at(25)).unwrap();
        assert_eq!(ticker.next().await, Some(at(25)));
        assert!(ticker.rx.is_empty());
        let again = tokio::time::timeout(Duration::from_millis(50), ticker.next()).await;
        assert!(again.is_err(), "the tick came twice");
    }
}
