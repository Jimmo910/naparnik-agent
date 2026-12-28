//! Terminal events as inputs of the app.

use std::collections::VecDeque;
use std::future::poll_fn;
use std::io;
use std::pin::pin;
use std::task::Poll;
use std::time::{Duration, Instant};

#[cfg(not(windows))]
pub(super) use crossterm::event::EventStream as Events;
use crossterm::event::{
    Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
#[cfg(not(windows))]
use futures_util::StreamExt as _;

use super::alt_codes::AltCodes;
#[cfg(windows)]
pub(super) use super::console_events::Events;
use super::now;
use super::signals::note_focus;
use crate::app::{App, AppInput, PassContext};
use crate::input::normalize_control;

/// An input without events for this long is empty ([`discard_waiting`]).
const QUIET: Duration = Duration::from_millis(20);

/// Count raw records, including ignored events, so a flood still yields to the engine and drawing.
const PASS_LIMIT: usize = 1024;
/// Allow the next key of a paste to arrive even at 25 ms per character.
const ENTER_WAIT: Duration = Duration::from_millis(30);

/// A Windows poll can consume a record that does not produce an event.
pub(super) enum Record {
    Event(io::Result<TermEvent>),
    #[cfg(windows)]
    Skipped,
}

async fn next_record(events: &mut Events) -> Option<Record> {
    #[cfg(windows)]
    {
        events.next_record().await
    }
    #[cfg(not(windows))]
    {
        events.next().await.map(Record::Event)
    }
}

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

    pub(super) async fn next_pass(&mut self) -> Option<Pass> {
        let events = &mut self.events;
        read_pass(&mut self.alt_codes, now, async || next_record(events).await).await
    }

    pub(super) async fn next_line_pass(&mut self) -> Option<Pass> {
        let events = &mut self.events;
        read_line_pass(&mut self.alt_codes, now, async || next_record(events).await).await
    }

    /// Only after the pass has won select: cancelling a wait must not drop Enter.
    pub(super) async fn prepare_pass(
        &mut self,
        pass: &mut Pass,
        may_submit: bool,
    ) -> Option<Instant> {
        let events = &mut self.events;
        pass.prepare(&mut self.alt_codes, may_submit, async || {
            next_record(events).await
        })
        .await
    }

    /// Pointer motion and focus reports must not restart the trust dialog's quiet timer.
    pub(super) async fn next_dialog_pass(&mut self) -> Option<Pass> {
        loop {
            let pass = self.next_pass().await?;
            if !pass.inputs.is_empty() || pass.error.is_some() {
                return Some(pass);
            }
            tokio::task::yield_now().await;
        }
    }
}

/// All keys have one time. Knowing there is text also protects a leading newline.
pub(super) struct Pass {
    pub(super) at: Instant,
    pub(super) context: PassContext,
    records: usize,
    inputs: VecDeque<(Option<bool>, AppInput)>,
    focus: Option<bool>,
    error: Option<io::Error>,
}

impl Pass {
    fn push(&mut self, codes: &mut AltCodes, record: Record) {
        self.records += 1;
        let event = match record {
            #[cfg(windows)]
            Record::Skipped => return,
            Record::Event(Ok(event)) => event,
            Record::Event(Err(error)) => {
                self.error = Some(error);
                return;
            }
        };
        note_focus(&mut self.focus, &event);
        let input = match event {
            TermEvent::Key(key) => key_input(codes, key, self.at),
            other => app_input(other, self.at),
        };
        // Alt codes have already become presses. An ordinary release needs no frame.
        if matches!(&input, Some(AppInput::Key(k, _)) if k.kind == KeyEventKind::Release) {
            return;
        }
        if let Some(input) = input {
            if self.context.text_at.is_none() && self.carries_text(&input) {
                self.context.text_at = Some(self.at);
            }
            self.inputs.push_back((self.focus.take(), input));
        }
    }

    /// Releases, focus changes and pointer movement do not type anything.
    fn is_key(input: &AppInput) -> bool {
        matches!(input, AppInput::Key(k, _) if k.kind == KeyEventKind::Press)
            || matches!(input, AppInput::Paste(_))
    }

    fn has_room(&self) -> bool {
        self.error.is_none() && self.records < PASS_LIMIT
    }

    pub(super) fn may_submit(&self, app: &App) -> bool {
        if app.dialog_open() {
            return false;
        }
        if self.edit_then_enter() {
            return !app.in_key_burst(self.at);
        }
        !app.input.is_empty()
    }

    /// Only plain Up or Backspace can precede a separate Enter. After a marked
    /// paste or Tab in the same pass, Enter stays in the field as a line break.
    fn edit_then_enter(&self) -> bool {
        if self.inputs.len() != 2 {
            return false;
        }
        let plain = |key: &KeyEvent| key.kind == KeyEventKind::Press && key.modifiers.is_empty();
        let edit = match &self.inputs[0].1 {
            AppInput::Key(k, _) => plain(k) && matches!(k.code, KeyCode::Up | KeyCode::Backspace),
            _ => false,
        };
        edit && matches!(&self.inputs[1].1, AppInput::Key(k, _) if plain(k) && k.code == KeyCode::Enter)
    }

    /// Start the work clock only for keyboard input. Keep the original key
    /// time and budget even if Enter waits for a continuation.
    async fn prepare(
        &mut self,
        codes: &mut AltCodes,
        may_submit: bool,
        mut next: impl AsyncFnMut() -> Option<Record>,
    ) -> Option<Instant> {
        let lone_enter = {
            let mut keys = self
                .inputs
                .iter()
                .map(|(_, i)| i)
                .filter(|i| Self::is_key(i));
            matches!(keys.next()?, AppInput::Key(k, _)
                if k.code == KeyCode::Enter && k.modifiers.is_empty())
                && keys.next().is_none()
        };
        let after_edit = self.edit_then_enter();
        if !(may_submit && (lone_enter || after_edit)) {
            return Some(self.at);
        }
        // A continuation makes even a leading Enter part of the pasted text.
        let _ = tokio::time::timeout(ENTER_WAIT, async {
            while self.has_room() {
                let Some(record) = next().await else { break };
                let index = self.inputs.len();
                self.push(codes, record);
                if self.inputs.get(index).is_some_and(|(_, i)| Self::is_key(i)) {
                    self.context.text_at = Some(self.at);
                    self.drain_ready(codes, &mut next).await;
                    break;
                }
            }
        })
        .await;
        self.context.enter_after_edit = after_edit && self.has_room() && self.inputs.len() == 2;
        Some(now())
    }

    async fn drain_ready(
        &mut self,
        codes: &mut AltCodes,
        next: &mut impl AsyncFnMut() -> Option<Record>,
    ) {
        poll_fn(|cx| {
            while self.has_room() {
                let Poll::Ready(Some(record)) = pin!(next()).poll(cx) else {
                    break;
                };
                self.push(codes, record);
            }
            Poll::Ready(())
        })
        .await;
    }

    fn carries_text(&self, input: &AppInput) -> bool {
        let AppInput::Key(key, _) = input else {
            return matches!(input, AppInput::Paste(_));
        };
        if key.kind != KeyEventKind::Press {
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            // A printable character, including AltGr, or a console paste shortcut.
            KeyCode::Char(_) if ctrl == alt => true,
            KeyCode::Char('v' | 'V' | 'j' | 'J') => ctrl,
            KeyCode::Insert => key.modifiers == KeyModifiers::SHIFT,
            // Two separators can be a paste made entirely of whitespace.
            KeyCode::Tab | KeyCode::Enter => self.inputs.iter().any(|(_, previous)| {
                matches!(previous, AppInput::Key(k, _) if k.kind == KeyEventKind::Press
                    && matches!(k.code, KeyCode::Tab | KeyCode::Enter))
            }),
            _ => false,
        }
    }

    /// Apply focus changes in order and report a read error only after earlier inputs.
    pub(super) fn next_input(
        &mut self,
        focused: &mut Option<bool>,
    ) -> io::Result<Option<AppInput>> {
        if let Some((focus, input)) = self.inputs.pop_front() {
            *focused = focus.or(*focused);
            return Ok(Some(input));
        }
        *focused = self.focus.take().or(*focused);
        self.error.take().map_or(Ok(None), Err)
    }
}

/// Line mode waits for a continuation on every separate Enter.
async fn read_line_pass(
    codes: &mut AltCodes,
    clock: impl Fn() -> Instant,
    mut next: impl AsyncFnMut() -> Option<Record>,
) -> Option<Pass> {
    let mut records = async || next().await.map(super::line::line_ending);
    let mut pass = read_pass(codes, clock, &mut records).await?;
    pass.prepare(codes, true, records).await;
    Some(pass)
}

/// Only the first event can suspend the task. Poll the rest with this task's waker:
/// the stream may already start waiting for the next pass when it returns Pending.
pub(super) async fn read_pass(
    codes: &mut AltCodes,
    clock: impl Fn() -> Instant,
    mut next: impl AsyncFnMut() -> Option<Record>,
) -> Option<Pass> {
    // Stamp the successful poll itself. Getting the first ready record can also take time.
    let (at, first) = {
        let mut event = pin!(next());
        poll_fn(|cx| {
            let at = clock();
            event.as_mut().poll(cx).map(|record| (at, record))
        })
        .await
    };
    let mut pass = Pass {
        at,
        context: PassContext::default(),
        records: 0,
        inputs: VecDeque::new(),
        focus: None,
        error: None,
    };
    pass.push(codes, first?);
    pass.drain_ready(codes, &mut next).await;
    Some(pass)
}

#[cfg(test)]
mod pass_tests;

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
