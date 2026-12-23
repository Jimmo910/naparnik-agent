//! Raw mode, bracketed paste, (where supported) the keyboard enhancement and the alternate
//! screen while a [`Guard`] lives; [`super::restore`] undoes them.

use std::io;
use std::sync::atomic::Ordering;

use crossterm::event::{
    EnableBracketedPaste, KeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{EnterAlternateScreen, enable_raw_mode, supports_keyboard_enhancement};

use super::keyboard::push_enhancement;
use super::{ALTERNATE, TERMINAL_STATE, restore};

pub(super) struct Guard {
    /// The terminal reports the keyboard enhancement (asked once).
    keyboard: bool,
}

impl Guard {
    pub(super) fn enter_adaptive() -> io::Result<Self> {
        let result = alternate_screen().and_then(|()| Self::enter());
        if result.is_err() {
            restore();
        }
        result
    }

    pub(super) fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut guard = Self { keyboard: false };
        execute!(io::stdout(), EnableBracketedPaste)?;
        // Not essential: a terminal that cannot report it keeps Ctrl+J for a new line.
        guard.keyboard = supports_keyboard_enhancement().unwrap_or(false);
        guard.push_keyboard();
        Ok(guard)
    }

    /// What [`Self::enter_adaptive`] set up, again after [`restore`] gave the terminal away.
    pub(super) fn resume_adaptive(&self) -> io::Result<()> {
        alternate_screen()?;
        enable_raw_mode()?;
        execute!(io::stdout(), EnableBracketedPaste)?;
        self.push_keyboard();
        Ok(())
    }

    fn push_keyboard(&self) {
        let _ = push_enhancement(&TERMINAL_STATE, self.keyboard, || {
            execute!(
                io::stdout(),
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )
        });
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}

fn alternate_screen() -> io::Result<()> {
    // Set the flag before writing so cleanup also runs after a partial write.
    TERMINAL_STATE.fetch_or(ALTERNATE, Ordering::SeqCst);
    // Not every terminal empties the alternate screen by itself, and the first frame writes
    // only the cells that are not blank.
    let clear = crossterm::terminal::Clear(crossterm::terminal::ClearType::All);
    execute!(io::stdout(), EnterAlternateScreen, clear)
}
