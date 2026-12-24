//! The window of the console and the text of the clipboard, for the terminal UI.

use std::ffi::c_void;
use std::ptr;
use std::slice;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows_sys::Win32::System::Console::GetConsoleWindow;

// Declared here: the parts of `windows-sys` that have these calls are not in the program, and a new
// part changes the reviewed package lists of the releases (`notices/graphs`).
#[link(name = "user32")]
unsafe extern "system" {
    fn GetClassNameW(window: HWND, name: *mut u16, room: i32) -> i32;
    fn IsWindowVisible(window: HWND) -> i32;
    fn OpenClipboard(owner: HWND) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(format: u32) -> HANDLE;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GlobalLock(memory: HGLOBAL) -> *mut c_void;
    fn GlobalUnlock(memory: HGLOBAL) -> i32;
    fn GlobalSize(memory: HGLOBAL) -> usize;
}

/// The class of the window the console draws itself. Under another terminal the console has a window of
/// the class `PseudoConsoleWindow` or a hidden one.
const CONSOLE_CLASS: &str = "ConsoleWindowClass";
/// Text in UTF-16; the system makes it from the other kinds of text.
const CF_UNICODETEXT: u32 = 13;
/// Another program may have the clipboard open for a moment.
const TRIES: u32 = 10;
const PAUSE: Duration = Duration::from_millis(10);

/// Whether the console draws its own window (`conhost.exe`): no other terminal shows this program.
pub fn in_console_window() -> bool {
    // SAFETY: no arguments; without a console the result is null.
    let window = unsafe { GetConsoleWindow() };
    if window.is_null() {
        return false;
    }
    let mut name = [0_u16; 64];
    // SAFETY: `name` has room for the 64 units, the closing zero included; for a window that is gone the
    // result is 0.
    let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), 64) };
    let length = usize::try_from(length).unwrap_or(0);
    // SAFETY: takes any handle, a window that is gone is not visible.
    let visible = unsafe { IsWindowVisible(window) } != 0;
    let class = String::from_utf16_lossy(name.get(..length).unwrap_or_default());
    visible && class == CONSOLE_CLASS
}

/// The text on the clipboard, empty when there is none; `None`: the clipboard cannot be read now.
pub fn clipboard_text() -> Option<String> {
    let _open = Clipboard::open()?;
    // SAFETY: this thread has the clipboard open.
    let memory = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if memory.is_null() {
        return Some(String::new());
    }
    // SAFETY: the memory is the clipboard's and stays while the clipboard is open, until the end of
    // this function.
    let start = unsafe { GlobalLock(memory) };
    if start.is_null() {
        return None;
    }
    // SAFETY: as above.
    let units = unsafe { GlobalSize(memory) } / size_of::<u16>();
    // SAFETY: `start` points at `GlobalSize` bytes, aligned for any type; nobody writes there while the
    // memory is locked, and the slice is gone after this statement.
    let text = text_of(unsafe { slice::from_raw_parts(start.cast::<u16>(), units) });
    // SAFETY: locked above, not used any more.
    unsafe { GlobalUnlock(memory) };
    Some(text)
}

/// The text up to its closing zero: the memory may be longer.
fn text_of(units: &[u16]) -> String {
    let text = units.split(|&unit| unit == 0).next();
    String::from_utf16_lossy(text.unwrap_or_default())
}

/// The clipboard while this thread has it open.
struct Clipboard;

impl Clipboard {
    fn open() -> Option<Self> {
        for _ in 0..TRIES {
            // SAFETY: null: no window of ours; closed when the value is dropped.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Some(Self);
            }
            thread::sleep(PAUSE);
        }
        None
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: opened by this thread.
        unsafe { CloseClipboard() };
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::os::windows::process::CommandExt as _;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::time::Instant;

    use super::*;

    /// Set for the child of the window test: the file for its answer.
    const ANSWER: &str = "NAPARNIK_TEST_CONSOLE_ANSWER";
    const WINDOW_TEST: &str =
        "console::tests::the_window_of_the_console_is_told_from_a_hidden_console";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn system32() -> PathBuf {
        Path::new(&env::var_os("SystemRoot").unwrap()).join("System32")
    }

    /// Whether the program ended well within a minute; a program that hangs is stopped.
    fn ends(mut child: Child) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            if let Some(status) = child.try_wait().unwrap() {
                return status.success();
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        false
    }

    /// The test starts itself again: in a console with its own window and in one without a window.
    #[test]
    fn the_window_of_the_console_is_told_from_a_hidden_console() {
        if let Some(answer) = env::var_os(ANSWER) {
            // The window may come up a little after the program.
            let start = Instant::now();
            while !in_console_window() && start.elapsed() < Duration::from_secs(3) {
                thread::sleep(PAUSE);
            }
            return fs::write(answer, in_console_window().to_string()).unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let this = env::current_exe().unwrap();
        let mut own = Command::new(system32().join("conhost.exe"));
        own.arg(&this);
        let mut hidden = Command::new(&this);
        hidden.creation_flags(CREATE_NO_WINDOW);
        for (name, mut command, want) in [("own", own, "true"), ("hidden", hidden, "false")] {
            let answer = dir.path().join(name);
            command.args([WINDOW_TEST, "--exact"]).env(ANSWER, &answer);
            ends(command.spawn().unwrap());
            assert_eq!(fs::read_to_string(&answer).unwrap(), want, "{name}");
        }
    }

    /// Only on GitHub's machines: the clipboard of a person is left alone.
    #[test]
    fn the_text_of_the_clipboard_is_read_whole() {
        if env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let text = "Процедура\r\n\tпривет 界 🎄";
        let set = Command::new(system32().join(r"WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg("Set-Clipboard -Value $env:TEXT")
            .env("TEXT", text)
            .spawn();
        assert!(ends(set.unwrap()), "the clipboard was not set");
        assert_eq!(clipboard_text().as_deref(), Some(text));
    }

    #[test]
    fn the_text_ends_at_its_zero() {
        let units: Vec<u16> = "да\0rest".encode_utf16().collect();
        assert_eq!(text_of(&units), "да");
        assert_eq!(text_of(&units[..2]), "да");
        assert_eq!(text_of(&[]), "");
    }
}
