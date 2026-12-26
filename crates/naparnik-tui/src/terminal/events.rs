//! Terminal events as inputs of the app.

use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::task::Poll;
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
        TermEvent::Paste(text) => Some(AppInput::Paste(text, at)),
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

    pub(super) async fn next_pass(&mut self) -> Option<Pass<'_>> {
        let events = &mut self.events;
        read_pass(&mut self.alt_codes, async || events.next().await).await
    }
}

pub(super) struct Pass<'a> {
    at: Instant,
    events: std::vec::IntoIter<io::Result<TermEvent>>,
    codes: &'a mut AltCodes,
}

impl Pass<'_> {
    /// Apply focus changes in order, so a later one cannot affect an earlier key.
    pub(super) fn next_input(
        &mut self,
        focused: &mut Option<bool>,
    ) -> io::Result<Option<AppInput>> {
        for event in &mut self.events {
            let event = event?;
            note_focus(focused, &event);
            let input = match event {
                TermEvent::Key(key) => key_input(self.codes, key, self.at),
                other => app_input(other, self.at),
            };
            if input.is_some() {
                return Ok(input);
            }
        }
        Ok(None)
    }
}

/// Wait only for the first event. Poll the rest with this task's waker: the stream may
/// already start waiting for the next pass when it reports Pending. No frame or other
/// work of the app can put a gap between keys that were ready together.
async fn read_pass(
    codes: &mut AltCodes,
    mut next: impl AsyncFnMut() -> Option<io::Result<TermEvent>>,
) -> Option<Pass<'_>> {
    let first = next().await?;
    let at = now();
    let mut events = vec![first];
    poll_fn(|cx| {
        while events.last().is_some_and(Result::is_ok) {
            let Poll::Ready(Some(event)) = pin!(next()).poll(cx) else {
                break;
            };
            events.push(event);
        }
        Poll::Ready(())
    })
    .await;
    Some(Pass {
        at,
        events: events.into_iter(),
        codes,
    })
}

#[cfg(test)]
mod pass_tests {
    use crossterm::event::{KeyCode, KeyModifiers};
    use futures_util::FutureExt as _;

    use super::*;

    #[test]
    fn one_pass_takes_every_ready_event_in_order_with_one_time() {
        let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mut events = std::iter::repeat_n(key(KeyCode::Char('a')), 300).chain([
            TermEvent::FocusLost,
            key(KeyCode::Enter),
            TermEvent::Resize(40, 10),
            key(KeyCode::Char('b')),
            key(KeyCode::Enter),
        ]);
        let mut codes = AltCodes::of_this_system();
        let mut pass = read_pass(&mut codes, async || match events.next() {
            Some(event) => Some(Ok(event)),
            None => std::future::pending().await,
        })
        .now_or_never()
        .unwrap()
        .unwrap();
        let mut focused = None;
        let at = pass.at;
        let mut inputs = Vec::new();
        while let Some(input) = pass.next_input(&mut focused).unwrap() {
            assert_eq!(focused, (inputs.len() >= 300).then_some(false));
            inputs.push(input);
        }
        assert_eq!(focused, Some(false));
        assert_eq!(inputs.len(), 304);
        for (i, input) in inputs.iter().enumerate() {
            if i == 301 {
                assert!(matches!(input, AppInput::Resize(40, 10)));
                continue;
            }
            let AppInput::Key(key, time) = input else {
                panic!("expected key at {i}");
            };
            assert_eq!(*time, at);
            let code = match i {
                300 | 303 => KeyCode::Enter,
                302 => KeyCode::Char('b'),
                _ => KeyCode::Char('a'),
            };
            assert_eq!(key.code, code);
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
        let pending = reader.next_pass().now_or_never();
        assert!(pending.is_none(), "the console had input");
        drop(reader);
        discard_waiting();
        other.join().unwrap().unwrap();
        assert!(input_is_free(), "a dropped reader still waits for input");
    }
}
