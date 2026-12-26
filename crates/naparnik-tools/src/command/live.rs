//! Live output of a running command for the front end ([`Event::ToolOutputDelta`]).
//!
//! The pieces are decoded like the final result (`output::decode`) and come in order. A UTF-8
//! character split between two reads is held back until it is complete. To keep a runaway
//! command (`yes`) from flooding the event channel, a piece is sent at most every
//! [`EMIT_INTERVAL`]; output arriving in between is collected, and of it only the last
//! [`TAIL_BYTES`] are kept (the front end shows the last lines only). What is still collected
//! is sent when the next read comes after the interval, by the timer of [`with_ticks`] (every
//! [`FLUSH_TICK`], so a command that prints and then goes quiet is seen at once), or at the end
//! of the run.

use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use naparnik_core::background::Job;
use naparnik_core::protocol::Event;
use naparnik_core::tool::ToolContext;
use tokio::sync::mpsc::UnboundedSender;

use super::output::{self, complete_len};

/// Minimum time between two pieces.
pub(crate) const EMIT_INTERVAL: Duration = Duration::from_millis(50);
/// The most output kept between two pieces.
pub(crate) const TAIL_BYTES: usize = 8 * 1024;
/// Period of the timer that sends held-back output.
pub(crate) const FLUSH_TICK: Duration = Duration::from_millis(100);

/// Now, for this module and the start of a [`Job`].
pub(crate) fn now() -> Instant {
    Instant::now()
}

/// The live output behind its mutex (a panic while it was held leaves it usable).
pub(crate) fn lock(live: &Mutex<LiveOutput>) -> MutexGuard<'_, LiveOutput> {
    live.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `work`; meanwhile every [`FLUSH_TICK`] the output `live` holds back is sent.
pub(crate) async fn with_ticks<T>(
    live: Option<&Mutex<LiveOutput>>,
    work: impl Future<Output = T>,
) -> T {
    let Some(live) = live else {
        return work.await;
    };
    let mut ticks = tokio::time::interval(FLUSH_TICK);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            out = &mut work => return out,
            _ = ticks.tick() => lock(live).tick(),
        }
    }
}

/// Sends the output of one call as [`Event::ToolOutputDelta`]s.
#[derive(Debug)]
pub(crate) struct LiveOutput {
    events: UnboundedSender<Event>,
    call_id: String,
    pending: Vec<u8>,
    last_emit: Option<Instant>,
    /// The call has its result: what the command prints now is not shown under it.
    finished: bool,
}

impl LiveOutput {
    /// `None` when nobody listens (no event channel or no call id in the context).
    pub(crate) fn new(ctx: &ToolContext) -> Option<Self> {
        Some(Self {
            events: ctx.events.clone()?,
            call_id: ctx.call_id.clone()?,
            pending: Vec::new(),
            last_emit: None,
            finished: false,
        })
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) {
        if self.finished {
            return;
        }
        self.pending.extend_from_slice(bytes);
        if self.pending.len() > TAIL_BYTES {
            let cut = tail_start(&self.pending, TAIL_BYTES);
            self.pending.drain(..cut);
        }
        if self
            .last_emit
            .is_none_or(|last| last.elapsed() >= EMIT_INTERVAL)
        {
            self.flush(false);
        }
    }

    /// Sends what is held back (an incomplete character stays until it is complete).
    pub(crate) fn tick(&mut self) {
        self.flush(false);
    }

    /// Sends what is left, an incomplete character included (decoded lossily).
    pub(crate) fn finish(&mut self) {
        self.flush(true);
        self.finished = true;
    }

    fn flush(&mut self, all: bool) {
        let end = if all {
            self.pending.len()
        } else {
            complete_len(&self.pending)
        };
        if end == 0 {
            return;
        }
        let text = output::decode(&self.pending[..end]);
        self.pending.drain(..end);
        self.last_emit = Some(now());
        let _ = self.events.send(Event::ToolOutputDelta {
            call_id: self.call_id.clone(),
            text,
        });
    }
}

/// Writes the output of a command into its [`Job`]: decoded, whole characters.
#[derive(Debug, Default)]
pub(crate) struct JobOutput(Vec<u8>);

impl JobOutput {
    pub(crate) fn push(&mut self, bytes: &[u8], job: &Job) {
        self.0.extend_from_slice(bytes);
        self.send(complete_len(&self.0), job);
    }

    /// The end of the output, an incomplete character included.
    pub(crate) fn finish(&mut self, job: &Job) {
        self.send(self.0.len(), job);
    }

    fn send(&mut self, end: usize, job: &Job) {
        if end > 0 {
            job.push(&output::decode(&self.0[..end]));
            self.0.drain(..end);
        }
    }
}

/// Where to cut `bytes` to keep at most `keep` bytes of its end: after the first newline in the
/// kept part if there is one (whole lines), else at the first character boundary.
fn tail_start(bytes: &[u8], keep: usize) -> usize {
    let start = bytes.len().saturating_sub(keep);
    if let Some(nl) = bytes[start..].iter().position(|b| *b == b'\n')
        && start + nl + 1 < bytes.len()
    {
        return start + nl + 1;
    }
    start
        + bytes[start..]
            .iter()
            .take_while(|b| **b & 0xC0 == 0x80)
            .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_incomplete_character_is_held_back() {
        let ya = "я".as_bytes();
        assert_eq!(complete_len(b"ab"), 2);
        assert_eq!(complete_len(&[b'a', ya[0]]), 1);
        assert_eq!(complete_len(&[b'a', ya[0], ya[1]]), 3);
        let euro = "€".as_bytes();
        assert_eq!(complete_len(&euro[..2]), 0);
        assert_eq!(complete_len(euro), 3);
        assert_eq!(complete_len(b""), 0);
    }

    const FILE_1251: &[u8] = &[0xD4, 0xE0, 0xE9, 0xEB];

    #[test]
    fn a_legacy_chunk_keeps_its_last_letter() {
        let end = complete_len(FILE_1251);
        let pieces = [&FILE_1251[..end], &FILE_1251[end..]];
        assert_eq!(pieces.map(output::decode_legacy).concat(), "Файл");
        assert_eq!(end, 4);
    }

    #[cfg(windows)]
    #[test]
    fn windows_saves_the_same_last_letter_as_the_command_result() {
        let job = Job::new("example", now());
        let mut output = JobOutput::default();
        output.push(FILE_1251, &job);
        output.finish(&job);
        assert_eq!(output::decode(FILE_1251), "Файл");
        assert_eq!(job.take_output().text, "Файл");
    }

    #[test]
    fn the_tail_starts_after_a_newline_or_at_a_character() {
        assert_eq!(tail_start(b"aaaa\nbbbb", 6), 5);
        let text = "яяяя".as_bytes();
        // Cutting at byte 3 (inside the second "я") moves to byte 4.
        assert_eq!(tail_start(text, 5), 4);
    }

    #[test]
    fn pieces_come_in_order_and_split_characters_are_joined() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir()).for_call("c7");
        ctx.events = Some(tx);
        let mut live = LiveOutput::new(&ctx).unwrap();
        let ya = "я".as_bytes();
        live.push(&[b'a', ya[0]]);
        // Within the interval: collected, sent at the end.
        live.push(&[ya[1], b'\n']);
        live.finish();
        let mut texts = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::ToolOutputDelta { call_id, text } => {
                    assert_eq!(call_id, "c7");
                    texts.push(text);
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(texts, ["a", "я\n"]);
    }

    #[tokio::test]
    async fn held_back_output_is_sent_by_the_timer_while_the_command_runs() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir()).for_call("c7");
        ctx.events = Some(tx);
        let live = Mutex::new(LiveOutput::new(&ctx).unwrap());
        live.lock().unwrap().push(b"a\n");
        // Within the interval: held back. The command then prints nothing for a while.
        live.lock().unwrap().push(b"b\n");
        let ya = "я".as_bytes();
        live.lock().unwrap().push(&ya[..1]);
        let started = Instant::now();
        with_ticks(
            Some(&live),
            tokio::time::sleep(FLUSH_TICK * 3 + FLUSH_TICK / 2),
        )
        .await;
        let mut texts = Vec::new();
        while let Ok(Event::ToolOutputDelta { text, .. }) = rx.try_recv() {
            texts.push(text);
        }
        // Sent by the timer, before the run ended; the half character still waits.
        assert_eq!(texts, ["a\n", "b\n"], "{:?}", started.elapsed());
        live.lock().unwrap().push(&ya[1..]);
        live.lock().unwrap().finish();
        assert!(matches!(rx.try_recv(), Ok(Event::ToolOutputDelta { text, .. }) if text == "я"));
    }

    #[test]
    fn nobody_listens_without_a_channel_or_a_call_id() {
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        assert!(LiveOutput::new(&ctx.for_call("c1")).is_none());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut ctx = ctx;
        ctx.events = Some(tx);
        assert!(LiveOutput::new(&ctx).is_none());
    }
}
