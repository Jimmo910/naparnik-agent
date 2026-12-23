//! A diagnostic log of a TUI that stops ticking: off by default; the host turns it on with
//! [`STALL_LOG_ENV`]` = <file>` and passes the path to [`crate::run`]. A line (seconds since the
//! TUI started, then what happened) is appended when
//! - `gap`: the loop was not woken for longer than [`THRESHOLD`] (it is woken at least every
//!   tick), with what woke it at last;
//! - `busy`: one pass of the loop (the app, the effects, the frame) took longer, with its parts;
//! - `tick thread`: the tick thread ([`crate::ticker`]) itself woke that late: the whole process
//!   got no CPU;
//! - `late tick`: a tick reached the loop that long after it was sent: the loop's thread was held;
//! - `runtime timers`: a timer of the async runtime (a probe task) fired that late: some task
//!   blocked the runtime (see [`crate::ticker`]); the TUI's tick no longer depends on it.
//!
//! Writing is best effort: a log that cannot be opened or written is silently off.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::task::JoinHandle;

/// The variable the host reads to turn the log on (a file path).
pub const STALL_LOG_ENV: &str = "NAPARNIK_TUI_STALL_LOG";

/// Gaps and passes longer than this are logged (ticks come every 100 ms).
pub(crate) const THRESHOLD: Duration = Duration::from_millis(500);

/// How often the runtime probe's timer fires.
const PROBE_PERIOD: Duration = Duration::from_millis(100);

/// The open log file and the start time of the run.
#[derive(Clone)]
struct Sink {
    file: Arc<Mutex<File>>,
    start: Instant,
}

impl Sink {
    fn line(&self, at: Instant, text: &str) {
        let secs = at.saturating_duration_since(self.start).as_secs_f64();
        if let Ok(mut file) = self.file.lock() {
            let _ = writeln!(file, "{secs:9.3} {text}");
        }
    }
}

/// The log of one run of the loop; every method does nothing when it is off.
pub(crate) struct StallLog {
    sink: Option<Sink>,
    now: fn() -> Instant,
    /// The end of the previous pass (the loop waited from then).
    idle_from: Instant,
    /// The start of the current pass and the end of its last part.
    pass: Option<(Instant, Instant)>,
    parts: Vec<(&'static str, Duration)>,
    last_tick: Option<Instant>,
    probe: Option<JoinHandle<()>>,
}

impl StallLog {
    /// Opens (appends to) `path`; `None` or a file that cannot be opened: off. With a log, a
    /// probe task watches the runtime's timers.
    pub(crate) fn open(path: Option<&Path>, now: fn() -> Instant) -> Self {
        let start = now();
        let file = path.and_then(|p| OpenOptions::new().create(true).append(true).open(p).ok());
        let sink = file.map(|file| Sink {
            file: Arc::new(Mutex::new(file)),
            start,
        });
        let probe = sink.clone().map(|sink| tokio::spawn(probe(sink, now)));
        if let Some(sink) = &sink {
            sink.line(
                start,
                &format!("started, threshold {} ms", THRESHOLD.as_millis()),
            );
        }
        Self {
            sink,
            now,
            idle_from: start,
            pass: None,
            parts: Vec::new(),
            last_tick: None,
            probe,
        }
    }

    /// The loop was woken by `what` (and, for a tick, the time the tick thread sent).
    pub(crate) fn woke(&mut self, what: &'static str, tick: Option<Instant>) {
        let Some(sink) = &self.sink else {
            return;
        };
        let now = (self.now)();
        let idle = now.saturating_duration_since(self.idle_from);
        if idle > THRESHOLD {
            sink.line(
                now,
                &format!("gap {} ms, woken by {what}", idle.as_millis()),
            );
        }
        if let Some(at) = tick {
            let late = now.saturating_duration_since(at);
            if late > THRESHOLD {
                sink.line(
                    now,
                    &format!("late tick: {} ms after it was sent", late.as_millis()),
                );
            }
            if let Some(last) = self.last_tick.replace(at) {
                let spacing = at.saturating_duration_since(last);
                if spacing > THRESHOLD {
                    sink.line(
                        now,
                        &format!("tick thread: {} ms between ticks", spacing.as_millis()),
                    );
                }
            }
        }
        self.pass = Some((now, now));
        self.parts.clear();
    }

    /// The part `name` of the pass ended now.
    pub(crate) fn part(&mut self, name: &'static str) {
        let (Some(_), Some((_, last))) = (&self.sink, &mut self.pass) else {
            return;
        };
        let now = (self.now)();
        self.parts
            .push((name, now.saturating_duration_since(*last)));
        *last = now;
    }

    /// The pass ended: logged when it was long.
    pub(crate) fn done(&mut self) {
        let (Some(sink), Some((start, _))) = (&self.sink, self.pass.take()) else {
            return;
        };
        let now = (self.now)();
        self.idle_from = now;
        let took = now.saturating_duration_since(start);
        if took > THRESHOLD {
            let parts: Vec<String> = self
                .parts
                .iter()
                .map(|(name, d)| format!("{name} {} ms", d.as_millis()))
                .collect();
            sink.line(
                now,
                &format!("busy {} ms: {}", took.as_millis(), parts.join(", ")),
            );
        }
    }
}

impl Drop for StallLog {
    fn drop(&mut self) {
        if let Some(probe) = self.probe.take() {
            probe.abort();
        }
    }
}

/// Logs when a timer of the runtime fires late.
async fn probe(sink: Sink, now: fn() -> Instant) {
    let mut timer = tokio::time::interval(PROBE_PERIOD);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    timer.tick().await;
    let mut last = now();
    loop {
        timer.tick().await;
        let at = now();
        let gap = at.saturating_duration_since(last);
        if gap > PROBE_PERIOD + THRESHOLD {
            sink.line(
                at,
                &format!(
                    "runtime timers: {} ms between ticks of a {} ms timer",
                    gap.as_millis(),
                    PROBE_PERIOD.as_millis()
                ),
            );
        }
        last = at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[tokio::test]
    async fn off_without_a_path_and_quiet_while_on_time() {
        let mut off = StallLog::open(None, Instant::now);
        off.woke("tick", Some(Instant::now()));
        off.part("app");
        off.done();
        assert!(off.sink.is_none() && off.probe.is_none());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stall.log");
        let mut log = StallLog::open(Some(&path), Instant::now);
        for _ in 0..3 {
            log.woke("tick", Some(Instant::now()));
            log.part("app");
            log.done();
        }
        drop(log);
        let text = read(&path);
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("started"), "{text}");
    }

    #[tokio::test]
    async fn a_gap_a_long_pass_and_late_ticks_are_logged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stall.log");
        let mut log = StallLog::open(Some(&path), Instant::now);
        let early = Instant::now();
        log.woke("tick", Some(early));
        log.done();
        std::thread::sleep(THRESHOLD + Duration::from_millis(100));
        // Sent before the sleep: late, and spaced by more than the threshold from the first.
        log.woke("key", None);
        std::thread::sleep(THRESHOLD + Duration::from_millis(100));
        log.part("draw");
        log.done();
        log.woke("tick", Some(early + THRESHOLD + Duration::from_millis(50)));
        log.done();
        drop(log);
        let text = read(&path);
        assert!(
            text.contains("gap ") && text.contains("woken by key"),
            "{text}"
        );
        assert!(text.contains("busy ") && text.contains("draw "), "{text}");
        assert!(text.contains("late tick: "), "{text}");
        assert!(text.contains("tick thread: "), "{text}");
    }

    /// The probe names a runtime whose only worker was blocked.
    #[test]
    fn the_probe_logs_stopped_runtime_timers() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stall.log");
        runtime.block_on(async {
            let log = StallLog::open(Some(&path), Instant::now);
            tokio::time::sleep(PROBE_PERIOD * 3).await;
            tokio::spawn(async { std::thread::sleep(THRESHOLD * 3) })
                .await
                .unwrap();
            tokio::time::sleep(PROBE_PERIOD * 3).await;
            drop(log);
        });
        let text = read(&path);
        assert!(text.contains("runtime timers: "), "{text}");
    }
}
