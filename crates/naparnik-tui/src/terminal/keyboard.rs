//! Tracks the optional keyboard protocol independently of the terminal's output backend.

use std::io;
use std::sync::atomic::{AtomicU8, Ordering};

const ENHANCED: u8 = 1;

/// Returns whether the terminal's supported keyboard enhancement was successfully pushed.
pub(super) fn push_enhancement(
    state: &AtomicU8,
    supported: bool,
    push: impl FnOnce() -> io::Result<()>,
) -> io::Result<bool> {
    if !supported {
        return Ok(false);
    }
    push()?;
    state.fetch_or(ENHANCED, Ordering::SeqCst);
    Ok(true)
}

/// Calls `pop` once after a successful push, preserving other terminal state bits.
pub(super) fn pop_enhancement(state: &AtomicU8, pop: impl FnOnce()) {
    if state.fetch_and(!ENHANCED, Ordering::SeqCst) & ENHANCED != 0 {
        pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::Command as _;
    use crossterm::event::{
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    };

    #[test]
    fn the_keyboard_enhancement_is_pushed_only_where_supported_and_popped_once() {
        // Test the actual ANSI command bytes without calling execute!, which may dispatch to
        // the legacy Win32 console API rather than this in-memory writer.
        let state = AtomicU8::new(2);
        let mut out = String::new();
        let push =
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES);
        let pop = PopKeyboardEnhancementFlags;
        let write_push = |out: &mut String| push.write_ansi(out).map_err(io::Error::other);
        assert!(!push_enhancement(&state, false, || write_push(&mut out)).unwrap());
        pop_enhancement(&state, || pop.write_ansi(&mut out).unwrap());
        assert!(out.is_empty());
        assert!(push_enhancement(&state, true, || write_push(&mut out)).unwrap());
        assert_eq!(out, "\x1b[>1u");
        out.clear();
        pop_enhancement(&state, || pop.write_ansi(&mut out).unwrap());
        assert_eq!(out, "\x1b[<1u");
        out.clear();
        pop_enhancement(&state, || pop.write_ansi(&mut out).unwrap());
        assert!(out.is_empty());
        assert_eq!(state.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn an_unsuccessful_push_does_not_pop() {
        let state = AtomicU8::new(0);
        let result = push_enhancement(&state, true, || Err(io::ErrorKind::Unsupported.into()));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Unsupported);
        let mut popped = false;
        pop_enhancement(&state, || popped = true);
        assert!(!popped);
    }
}
