//! Look at one Windows input record before the terminal library combines UTF-16 units.

use std::io;
use std::time::Duration;

use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Console::{
    GetStdHandle, INPUT_RECORD, KEY_EVENT, LEFT_ALT_PRESSED, LEFT_CTRL_PRESSED, PeekConsoleInputW,
    RIGHT_ALT_PRESSED, RIGHT_CTRL_PRESSED, ReadConsoleInputW, SHIFT_PRESSED, STD_INPUT_HANDLE,
};
use windows_sys::Win32::System::Threading::WaitForSingleObject;

/// The first record. Only a surrogate is removed from the input queue.
pub enum Front {
    Empty,
    Other,
    Surrogate {
        unit: u16,
        down: bool,
        shift: bool,
        alt: bool,
        control: bool,
    },
}

/// Wait without taking a key. A cancelled wait leaves the console intact.
pub fn wait(step: Duration) -> io::Result<bool> {
    let ms = step.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: the standard handle is borrowed, and Windows checks its validity.
    match unsafe { WaitForSingleObject(GetStdHandle(STD_INPUT_HANDLE), ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Called by the console's sole reader, never by its waiting thread.
pub fn front() -> io::Result<Front> {
    let mut record = INPUT_RECORD::default();
    let mut count = 0;
    // SAFETY: this handle stays owned by the process.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    // SAFETY: both pointers are writable, the buffer holds the one requested record.
    if unsafe { PeekConsoleInputW(input, &mut record, 1, &mut count) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if count == 0 {
        return Ok(Front::Empty);
    }
    let Some(half) = surrogate(&record) else {
        return Ok(Front::Other);
    };
    // SAFETY: same storage as above, still the only reader of the queued record.
    if unsafe { ReadConsoleInputW(input, &mut record, 1, &mut count) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(half)
}

fn surrogate(record: &INPUT_RECORD) -> Option<Front> {
    if u32::from(record.EventType) != KEY_EVENT {
        return None;
    }
    // SAFETY: KEY_EVENT selects KeyEvent and the W calls provide UnicodeChar.
    let (key, unit) = unsafe {
        let key = record.Event.KeyEvent;
        (key, key.uChar.UnicodeChar)
    };
    let state = key.dwControlKeyState;
    (0xd800..=0xdfff)
        .contains(&unit)
        .then_some(Front::Surrogate {
            unit,
            down: key.bKeyDown != 0,
            shift: state & SHIFT_PRESSED != 0,
            alt: state & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED) != 0,
            control: state & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Console::{
        INPUT_RECORD_0, KEY_EVENT_RECORD, KEY_EVENT_RECORD_0,
    };

    #[test]
    fn only_the_surrogate_records_of_a_paste_are_taken() {
        let mut halves = Vec::new();
        for unit in "界😀e\u{301}".encode_utf16() {
            for down in [true, false] {
                let key = KEY_EVENT_RECORD {
                    bKeyDown: i32::from(down),
                    uChar: KEY_EVENT_RECORD_0 { UnicodeChar: unit },
                    ..Default::default()
                };
                let record = INPUT_RECORD {
                    EventType: KEY_EVENT as u16,
                    Event: INPUT_RECORD_0 { KeyEvent: key },
                };
                if let Some(Front::Surrogate { unit, down, .. }) = surrogate(&record) {
                    halves.push((unit, down));
                }
            }
        }
        assert_eq!(
            halves,
            [
                (0xd83d, true),
                (0xd83d, false),
                (0xde00, true),
                (0xde00, false)
            ]
        );
    }
}
