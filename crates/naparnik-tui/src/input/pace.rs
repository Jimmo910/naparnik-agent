//! Timing of inserted characters, shared by the full-screen and line editors.
use std::time::{Duration, Instant};

use super::paste::MIN_BURST_CHARS;

const FAST_CHAR_GAP: Duration = Duration::from_millis(25);
const PASTE_ENTER_GAP: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pace {
    last: Option<Instant>,
    run: usize,
    inserted: usize,
    fast: usize,
    burst: bool,
    fast_tail: bool,
    /// The choice applies to the exact text returned by the file prompt.
    pub(super) kept_path: Option<Instant>,
}

impl Pace {
    pub(crate) fn break_run(&mut self) {
        self.last = None;
        self.run = 0;
    }

    pub(crate) fn after_paste(&mut self, at: Option<Instant>) {
        self.last = at;
        self.run = 0;
        self.clear_tail();
    }

    pub(crate) fn paste_comment(&mut self, text: &str) {
        self.after_paste(None);
        self.inserted += text.chars().count();
    }

    /// An edit can remove the final pair while the same burst is still arriving.
    pub(crate) fn clear_tail(&mut self) {
        self.fast_tail = false;
    }

    fn gap(&self, at: Instant) -> Duration {
        self.last
            .map_or(Duration::MAX, |prev| at.saturating_duration_since(prev))
    }

    pub(crate) fn continuing(&self, at: Instant) -> bool {
        self.run >= MIN_BURST_CHARS && self.gap(at) < PASTE_ENTER_GAP
    }

    pub(crate) fn together(&self, at: Instant) -> bool {
        self.gap(at) <= FAST_CHAR_GAP || self.continuing(at)
    }

    /// Use read times. Only the first pair in a run contributes two characters.
    pub(crate) fn insert(&mut self, at: Instant, joined_enter: bool) {
        self.inserted += 1;
        if self.run > 0 && self.gap(at) <= FAST_CHAR_GAP {
            self.fast += 1 + usize::from(self.run == 1);
            self.run += 1;
        } else if !self.continuing(at) {
            self.run = 1;
        }
        self.last = Some(at);
        self.fast_tail = self.run > 1;
        self.burst |= joined_enter || self.run >= MIN_BURST_CHARS;
    }

    pub(crate) fn require_confirmation(&mut self) {
        self.kept_path = None;
        self.burst = true;
    }

    pub(crate) fn came_fast(&self) -> bool {
        self.burst && self.kept_path.is_none()
    }

    pub(crate) fn just_returned(&self, at: Instant) -> bool {
        self.kept_path
            .is_some_and(|then| at.saturating_duration_since(then) < crate::app::ANSWER_DELAY)
    }

    pub(crate) fn needs_confirmation(&self, text: &str, command: bool) -> bool {
        if self.kept_path.is_some() {
            return false;
        }
        self.burst
            || (self.fast_tail
                && (text.starts_with('!')
                    || text.trim_start().starts_with('/')
                    || text.chars().nth(3).is_none()))
            || (command && self.fast > 0 && self.fast >= self.inserted.div_ceil(2))
    }
}
