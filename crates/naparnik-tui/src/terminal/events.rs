//! Terminal events as inputs of the app.

use std::io;
use std::time::{Duration, Instant};

#[cfg(not(windows))]
pub(super) use crossterm::event::EventStream as Events;
use crossterm::event::{Event as TermEvent, KeyEvent, MouseButton, MouseEventKind};
#[cfg(not(windows))]
use futures_util::StreamExt as _;

use super::alt_codes::AltCodes;
#[cfg(windows)]
pub(super) use super::console_events::Events;
use super::now;
use super::signals::note_focus;
use crate::app::AppInput;
use crate::input::normalize_control;

/// An input without events for this long is empty ([`discard_waiting`]).
const QUIET: Duration = Duration::from_millis(20);

/// What a terminal event means for the app (`None`: nothing); a key carries `at`, the time it was
/// read (the app tells typed keys from a burst and from keys in flight by it). A raw control
/// character becomes its Ctrl+letter or its own key ([`normalize_control`]).
pub fn app_input(event: TermEvent, at: Instant) -> Option<AppInput> {
    match event {
        TermEvent::Key(key) => Some(AppInput::Key(normalize_control(key), at)),
        TermEvent::Paste(text) => Some(AppInput::Paste(text)),
        TermEvent::Resize(width, height) => Some(AppInput::Resize(width, height)),
        TermEvent::Mouse(mouse) => matches!(
            mouse.kind,
            MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::Down(MouseButton::Left)
                | MouseEventKind::Drag(MouseButton::Left)
                | MouseEventKind::Up(MouseButton::Left)
        )
        .then_some(AppInput::Mouse(mouse, at)),
        TermEvent::FocusGained | TermEvent::FocusLost => None,
    }
}

/// Takes what waits in the console's input before another program gets it: the release of the keys that
/// called for it and the resize the console reports when the alternate screen is left. The MSYS programs
/// (vim and nano of Git) read their input, write it back and compare, and may hang on such records.
/// Only while no [`Events`] exist.
pub(super) fn discard_waiting() {
    while matches!(crossterm::event::poll(QUIET), Ok(true)) && crossterm::event::read().is_ok() {}
}

/// A key as an input of the app: the character of a Windows Alt code comes as an ordinary press
/// ([`AltCodes`]).
pub(super) fn key_input(codes: &mut AltCodes, key: KeyEvent, at: Instant) -> Option<AppInput> {
    match codes.take(key, at) {
        Some(key) => app_input(TermEvent::Key(key), at),
        None => Some(AppInput::LostKey(at)),
    }
}

/// The terminal events of one input loop.
pub(super) struct Reader {
    events: Events,
    alt_codes: AltCodes,
}

impl Reader {
    pub(super) fn new() -> Self {
        Self {
            events: Events::new(),
            alt_codes: AltCodes::of_this_system(),
        }
    }
}

/// The next terminal event the app has a use for; the others (Windows reports every move of the
/// pointer) must not cost a frame. The focus reports go to `focused`.
pub(super) async fn next_input(
    reader: &mut Reader,
    focused: &mut Option<bool>,
) -> Option<io::Result<AppInput>> {
    loop {
        match reader.events.next().await? {
            Ok(event) => {
                note_focus(focused, &event);
                let input = match event {
                    TermEvent::Key(key) => key_input(&mut reader.alt_codes, key, now()),
                    other => app_input(other, now()),
                };
                if let Some(input) = input {
                    return Some(Ok(input));
                }
            }
            Err(e) => return Some(Err(e)),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::mpsc;
    use std::thread;

    use crossterm::event::EventStream;
    use futures_util::FutureExt as _;

    use super::*;

    /// Whether nothing waits for the console's input: what waits holds crossterm's lock, and a new event
    /// stream takes it.
    fn input_is_free() -> bool {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            drop(EventStream::new());
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(5)).is_ok()
    }

    /// A wait of ours that outlives the reader takes the first key of the editor. The reader goes
    /// here while it waits and another poll (as of `discard_waiting`) is under way.
    #[test]
    fn nothing_waits_for_the_console_input_once_the_reader_is_gone() {
        discard_waiting();
        let mut reader = Reader::new();
        let other = thread::spawn(|| crossterm::event::poll(Duration::from_millis(500)));
        thread::sleep(Duration::from_millis(100));
        let pending = next_input(&mut reader, &mut None).now_or_never();
        assert!(pending.is_none(), "the console had input");
        drop(reader);
        discard_waiting();
        other.join().unwrap().unwrap();
        assert!(input_is_free(), "a dropped reader still waits for input");
    }
}
