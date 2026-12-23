//! Mouse reporting of the terminal, switched off again on every way out ([`super::restore`]), and
//! the terminal's own clipboard.

use std::fmt;
use std::io::{self, Write as _};
use std::sync::atomic::{AtomicU8, Ordering};

use crossterm::event::DisableMouseCapture;
use crossterm::{Command, execute};

const MOUSE: u8 = 4;

/// Buttons and the wheel (1000), moves with a button down (1002), with SGR coordinates (1006). Not crossterm's
/// `EnableMouseCapture`: that also reports every move of the pointer, and moves on their way at the
/// exit would be typed into the shell.
struct EnableMouse;

impl Command for EnableMouse {
    fn write_ansi(&self, f: &mut impl fmt::Write) -> fmt::Result {
        f.write_str("\x1b[?1000h\x1b[?1002h\x1b[?1006h")
    }

    #[cfg(windows)]
    fn execute_winapi(&self) -> io::Result<()> {
        crossterm::event::EnableMouseCapture.execute_winapi()
    }

    /// As for crossterm's command: the console reports the mouse by its input mode, which
    /// `DisableMouseCapture` puts back.
    #[cfg(windows)]
    fn is_ansi_code_supported(&self) -> bool {
        false
    }
}

/// Switches the reporting on the real terminal; what is already so is not written again.
pub(super) fn capture(state: &AtomicU8, on: bool) -> io::Result<()> {
    switch(state, on, || {
        if on {
            execute!(io::stdout(), EnableMouse)
        } else {
            execute!(io::stdout(), DisableMouseCapture)
        }
    })
}

fn switch(state: &AtomicU8, on: bool, write: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    // The flag before the write, so a partly written switch-on is undone as well.
    let before = if on {
        state.fetch_or(MOUSE, Ordering::SeqCst)
    } else {
        state.fetch_and(!MOUSE, Ordering::SeqCst)
    };
    if (before & MOUSE != 0) == on {
        return Ok(());
    }
    write()
}

/// Asks the terminal to put `text` on its clipboard (OSC 52).
pub fn terminal_copy(text: &str) -> io::Result<()> {
    let mut out = io::stdout();
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    out.flush()
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |at: usize| u32::from(chunk.get(at).copied().unwrap_or_default());
        let group = byte(0) << 16 | byte(1) << 8 | byte(2);
        for digit in 0..4 {
            let value = group >> (18 - 6 * digit) & 63;
            out.push(if digit <= chunk.len() {
                char::from(DIGITS[value as usize])
            } else {
                '='
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_as_in_rfc_4648() {
        for (text, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
            ("ёж>?", "0ZHQtj4/"),
        ] {
            assert_eq!(base64(text.as_bytes()), want);
        }
    }

    #[test]
    fn the_reporting_is_switched_once_each_way_and_off_after_a_failed_start() {
        let state = AtomicU8::new(2);
        let writes = std::cell::RefCell::new(Vec::new());
        let to = |on: bool, result: io::Result<()>| {
            switch(&state, on, || {
                writes.borrow_mut().push(on);
                result
            })
        };
        to(false, Ok(())).unwrap();
        assert!(writes.borrow().is_empty());
        to(true, Ok(())).unwrap();
        to(true, Ok(())).unwrap();
        to(false, Ok(())).unwrap();
        to(false, Ok(())).unwrap();
        assert_eq!(*writes.borrow(), [true, false]);
        assert!(to(true, Err(io::ErrorKind::BrokenPipe.into())).is_err());
        to(false, Ok(())).unwrap();
        assert_eq!(*writes.borrow(), [true, false, true, false]);
        assert_eq!(state.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn everything_switched_on_is_switched_off() {
        let (mut on, mut off) = (String::new(), String::new());
        EnableMouse.write_ansi(&mut on).unwrap();
        DisableMouseCapture.write_ansi(&mut off).unwrap();
        for mode in on.split_terminator('h') {
            assert!(off.contains(&format!("{mode}l")), "{mode:?} in {off:?}");
        }
    }
}
