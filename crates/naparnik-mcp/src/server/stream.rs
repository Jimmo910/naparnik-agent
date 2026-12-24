//! How long `rmcp` tries to restore a stream of events that broke off: by itself it never stops. When it
//! has given up, requests may still go through, but the server can ask us nothing any more, so the next
//! call or `/mcp` connects anew.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rmcp::transport::common::client_side_sse::SseRetryPolicy;

/// Attempts in a row, about five minutes with the pauses before them.
const MAX_ATTEMPTS: usize = 10;
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// The streams of one connection. The clones share it.
#[derive(Debug, Clone, Default)]
pub(super) struct Streams {
    lost: Arc<AtomicBool>,
}

impl Streams {
    /// A stream could not be restored.
    pub(super) fn are_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn lose(&self) {
        assert_eq!(self.retry(MAX_ATTEMPTS), None);
    }
}

impl SseRetryPolicy for Streams {
    /// The pause before the next attempt after `failed` ones.
    fn retry(&self, failed: usize) -> Option<Duration> {
        if failed >= MAX_ATTEMPTS {
            self.lost.store(true, Ordering::Relaxed);
            return None;
        }
        let doubled = u32::try_from(failed).map_or(u32::MAX, |times| 2u32.saturating_pow(times));
        Some(FIRST_PAUSE.saturating_mul(doubled).min(LONGEST_PAUSE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_is_given_up_after_some_minutes() {
        let streams = Streams::default();
        let pauses: Vec<Duration> = (0..).map_while(|failed| streams.retry(failed)).collect();
        assert_eq!(pauses.len(), MAX_ATTEMPTS);
        assert!(pauses.is_sorted() && pauses[0] == FIRST_PAUSE, "{pauses:?}");
        let all: Duration = pauses.iter().sum();
        assert!((240..=360).contains(&all.as_secs()), "{all:?}");
        assert!(streams.are_lost());
        assert!(!Streams::default().are_lost());
    }
}
