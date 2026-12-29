//! The events of the Windows console, with a wait that surely ends.
//!
//! crossterm's `EventStream` waits for input in a thread of its own without a limit. Dropping the stream
//! wakes that wait through a semaphore every other poll of the process shares: when another poll takes the
//! wake, the thread waits on and takes the first record of the program that has the console by then, the
//! external editor. Here the thread waits in short steps, and dropping [`Events`] waits for its end.

use std::io::{self, IsTerminal as _};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, poll, read};
use naparnik_winsandbox::console_keys::{self, Front};
use tokio::sync::Notify;

use super::events::Record;

/// One step of the wait, and so the longest time that dropping [`Events`] takes. Input ends a step at once.
const STEP: Duration = Duration::from_millis(50);

/// The events of the console, as `EventStream` gives them on the other systems.
pub(super) struct Events {
    /// Each message asks the thread to wait for input once; without the sender the thread ends.
    asks: Option<Sender<()>>,
    /// The thread was asked, and its answer has not been seen yet.
    asked: bool,
    ready: Arc<Notify>,
    thread: Option<JoinHandle<()>>,
    pairs: Surrogates,
}

impl Events {
    pub(super) fn new() -> Self {
        let (asks, asked) = channel();
        let ready = Arc::new(Notify::new());
        let told = Arc::clone(&ready);
        let thread = std::thread::spawn(move || wait_when_asked(&asked, &told));
        Self {
            asks: Some(asks),
            asked: false,
            ready,
            thread: Some(thread),
            pairs: Surrogates::default(),
        }
    }

    /// The next event. Cancel-safe: nothing is awaited after an event is read, and what the thread found
    /// stays in the console's queue, also for the next `Events`.
    pub(super) async fn next(&mut self) -> Option<io::Result<Event>> {
        loop {
            if let Record::Event(event) = self.next_record().await? {
                return Some(event);
            }
        }
    }

    pub(super) async fn next_record(&mut self) -> Option<Record> {
        loop {
            // Finish a previous wait even if the caller cancelled its future.
            if self.asked {
                self.ready.notified().await;
                self.asked = false;
            }
            if let Some(record) = self.pairs.next() {
                return Some(record);
            }
            self.asks.as_ref()?.send(()).ok()?;
            self.asked = true;
        }
    }
}

/// A paste can release each half before pressing the next. Match the two
/// presses independently of the two releases, even across input passes.
#[derive(Default)]
struct Surrogates {
    high: [Option<u16>; 2],
    pressed: Option<char>,
}

impl Surrogates {
    fn next(&mut self) -> Option<Record> {
        if !io::stdin().is_terminal() {
            return poll_record(poll(Duration::ZERO), || false, read);
        }
        match console_keys::front() {
            Ok(Front::Empty) => None,
            Ok(Front::Other) => {
                let ready = poll(Duration::ZERO);
                let record = poll_record(ready, naparnik_winsandbox::console_input_waiting, read);
                if matches!(record, Some(Record::Event(Ok(Event::Key(_))))) {
                    *self = Self::default();
                }
                record
            }
            Ok(Front::Surrogate {
                unit,
                down,
                shift,
                alt,
                control,
            }) => {
                let mut modifiers = KeyModifiers::NONE;
                modifiers.set(KeyModifiers::SHIFT, shift);
                modifiers.set(KeyModifiers::ALT, alt);
                modifiers.set(KeyModifiers::CONTROL, control);
                Some(self.take(unit, down, modifiers))
            }
            Err(error) => Some(Record::Event(Err(error))),
        }
    }

    fn take(&mut self, unit: u16, down: bool, modifiers: KeyModifiers) -> Record {
        let high = &mut self.high[usize::from(down)];
        if unit < 0xdc00 {
            *high = Some(unit);
            return Record::Skipped;
        }
        let Some(first) = high.take() else {
            return Record::Skipped;
        };
        let Some(Ok(c)) = char::decode_utf16([first, unit]).next() else {
            return Record::Skipped;
        };
        // An Alt code has only releases. A matching press already typed it.
        if down {
            self.pressed = Some(c);
        } else if self.pressed.take() == Some(c) {
            return Record::Skipped;
        }
        Record::Event(Ok(Event::Key(KeyEvent::new(KeyCode::Char(c), modifiers))))
    }
}

/// A Shift record, for example, gives no event. Count the attempt against
/// the pass limit even if the poll merely missed the reader lock.
pub(super) fn poll_record(
    ready: io::Result<bool>,
    waiting: impl FnOnce() -> bool,
    read_event: impl FnOnce() -> io::Result<Event>,
) -> Option<Record> {
    match ready {
        Ok(true) => Some(Record::Event(read_event())),
        Ok(false) => waiting().then_some(Record::Skipped),
        Err(error) => Some(Record::Event(Err(error))),
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.asks = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The thread: an error ends a wait too, the reader meets it in its own poll.
fn wait_when_asked(asks: &Receiver<()>, ready: &Notify) {
    let wait = if io::stdin().is_terminal() {
        console_keys::wait
    } else {
        poll
    };
    while asks.recv().is_ok() {
        while matches!(wait(STEP), Ok(false)) {
            if asks.try_recv() == Err(TryRecvError::Disconnected) {
                return;
            }
        }
        ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEventKind;

    #[test]
    fn a_pair_makes_one_press_also_with_releases_between_halves() {
        let mut decoder = Surrogates::default();
        for kinds in [&[true][..], &[true, false], &[false]] {
            let mut text = String::new();
            for c in "界😀😀𐐀e\u{301}".chars() {
                if c.len_utf16() == 1 {
                    text.push(c);
                    continue;
                }
                for &unit in c.encode_utf16(&mut [0; 2]).iter() {
                    for &down in kinds {
                        let record = decoder.take(unit, down, KeyModifiers::NONE);
                        if let Record::Event(event) = record {
                            let Event::Key(key) = event.unwrap() else {
                                panic!("expected key");
                            };
                            assert_eq!(key.kind, KeyEventKind::Press);
                            text.push(key.code.as_char().unwrap());
                        }
                    }
                }
            }
            assert_eq!(text, "界😀😀𐐀e\u{301}");
        }
    }

    #[test]
    fn a_release_pair_after_both_presses_does_not_repeat_the_character() {
        let mut decoder = Surrogates::default();
        let mut text = String::new();
        for down in [true, false] {
            for unit in [0xd83d, 0xde00] {
                if let Record::Event(Ok(Event::Key(key))) =
                    decoder.take(unit, down, KeyModifiers::NONE)
                {
                    text.push(key.code.as_char().unwrap());
                }
            }
        }
        assert_eq!(text, "😀");
    }

    #[test]
    fn a_broken_pair_does_not_take_the_next_character() {
        let mut decoder = Surrogates::default();
        for unit in [0xde00, 0xd800, 0xd83d] {
            let record = decoder.take(unit, true, KeyModifiers::NONE);
            assert!(matches!(record, Record::Skipped));
        }
        let record = decoder.take(0xde00, true, KeyModifiers::SHIFT);
        let Record::Event(Ok(Event::Key(key))) = record else {
            panic!("expected press");
        };
        assert_eq!(key.code, KeyCode::Char('😀'));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);
    }
}
