//! The window of the console and the text of the clipboard, for the terminal UI.

use std::ffi::c_void;
use std::io;
use std::ptr;
use std::slice;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows_sys::Win32::System::Console::{
    GetConsoleWindow, GetNumberOfConsoleInputEvents, GetStdHandle, STD_INPUT_HANDLE,
};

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

/// The class of the window the console draws itself; hidden, it shows nothing to the user.
const CONSOLE_CLASS: &str = "ConsoleWindowClass";
/// The class of the window nobody sees that the console has under another terminal, such as Windows
/// Terminal (`InteractivityFactory::CreatePseudoWindow` in
/// <https://github.com/microsoft/terminal/blob/main/src/interactivity/base/InteractivityFactory.cpp>).
const PSEUDO_CLASS: &str = "PseudoConsoleWindow";
/// Text in UTF-16; the system makes it from the other kinds of text.
const CF_UNICODETEXT: u32 = 13;
/// Another program may have the clipboard open for a moment.
const TRIES: u32 = 10;
const PAUSE: Duration = Duration::from_millis(10);

/// A zero-time poll may have consumed a modifier while more input is queued.
/// Without a console the ordinary event reader handles waiting and errors.
pub fn console_input_waiting() -> bool {
    let mut count = 0;
    // SAFETY: the standard input handle is borrowed. The system rejects invalid
    // handles and writes at most one count into our local variable.
    unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE);
        GetNumberOfConsoleInputEvents(input, &mut count) != 0 && count != 0
    }
}

/// Whether the console draws its own window (`conhost.exe`): no other terminal shows this program.
pub fn in_console_window() -> bool {
    let window = console_window();
    // SAFETY: takes any handle; null and a window that is gone are not visible.
    let visible = unsafe { IsWindowVisible(window) } != 0;
    visible && class_of(window) == CONSOLE_CLASS
}

/// Whether another terminal on this computer shows the program through a pseudo console. Also when the
/// system started that terminal for it, and no variable tells which one it is.
pub fn in_pseudo_console() -> bool {
    class_of(console_window()) == PSEUDO_CLASS
}

fn console_window() -> HWND {
    // SAFETY: no arguments; without a console the result is null.
    unsafe { GetConsoleWindow() }
}

/// Empty for null and for a window that is gone.
fn class_of(window: HWND) -> String {
    let mut name = [0_u16; 64];
    // SAFETY: `name` has room for the 64 units, the closing zero included; without a window the result
    // is 0.
    let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), 64) };
    let length = usize::try_from(length).unwrap_or(0);
    String::from_utf16_lossy(name.get(..length).unwrap_or_default())
}

/// The text on the clipboard, empty when there is none. `limit`: a text that takes more bytes there is not
/// read, the error is [`io::ErrorKind::FileTooLarge`]. Any other error: the clipboard cannot be read now.
pub fn clipboard_text(limit: usize) -> io::Result<String> {
    let _open = Clipboard::open()?;
    // SAFETY: this thread has the clipboard open.
    let memory = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if memory.is_null() {
        return Ok(String::new());
    }
    // SAFETY: the memory is the clipboard's and stays while the clipboard is open, until the end of
    // this function.
    let units = units_within(unsafe { GlobalSize(memory) }, limit)?;
    // SAFETY: as above.
    let start = unsafe { GlobalLock(memory) };
    if start.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `start` points at `GlobalSize` bytes, aligned for any type; nobody writes there while the
    // memory is locked, and the slice is gone after this statement.
    let text = text_of(unsafe { slice::from_raw_parts(start.cast::<u16>(), units) });
    // SAFETY: locked above, not used any more.
    unsafe { GlobalUnlock(memory) };
    Ok(text)
}

/// The UTF-16 units in a memory of `bytes`, unless it is over `limit`.
fn units_within(bytes: usize, limit: usize) -> io::Result<usize> {
    if bytes > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes / size_of::<u16>())
}

/// The text up to its closing zero: the memory may be longer.
fn text_of(units: &[u16]) -> String {
    let text = units.split(|&unit| unit == 0).next();
    String::from_utf16_lossy(text.unwrap_or_default())
}

/// The clipboard while this thread has it open.
struct Clipboard;

impl Clipboard {
    fn open() -> io::Result<Self> {
        for _ in 0..TRIES {
            // SAFETY: null: no window of ours; closed when the value is dropped.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Ok(Self);
            }
            thread::sleep(PAUSE);
        }
        Err(io::ErrorKind::ResourceBusy.into())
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
    use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
    use std::os::windows::process::CommandExt as _;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    use super::*;

    /// Set for the child of the window test: the file for its answer.
    const ANSWER: &str = "NAPARNIK_TEST_CONSOLE_ANSWER";
    const WINDOW_TEST: &str =
        "console::tests::the_window_of_the_console_is_told_from_a_hidden_console";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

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

    /// `conhost.exe` as a person starts it: without standard handles. With any of them it serves another
    /// terminal through them, and where the input ends, as in CI, it closes the console at once, often
    /// before its program has answered (`ConsoleArguments::InConptyMode`, `VtInputThread::_InputThread` in
    /// <https://github.com/microsoft/terminal/tree/main/src/host>).
    fn conhost() -> Command {
        // SAFETY: null is no handle: nothing is owned, and the standard library passes it on as "none".
        let none = || Stdio::from(unsafe { OwnedHandle::from_raw_handle(ptr::null_mut()) });
        let mut command = Command::new(system32().join("conhost.exe"));
        command.stdin(none()).stdout(none()).stderr(none());
        // Without this flag Windows itself gives the new process the values of our handles.
        command.creation_flags(DETACHED_PROCESS);
        command
    }

    /// What the child wrote to `file`; `None` when nothing came in time. Does not count on the process
    /// that was started to end after the child.
    fn answer_in(file: &Path) -> Option<String> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            if let Ok(answer) = fs::read_to_string(file) {
                return Some(answer);
            }
            thread::sleep(Duration::from_millis(50));
        }
        None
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
            let found = format!("{} {}", in_console_window(), in_pseudo_console());
            // Renamed into place: the parent must not read a half-written answer.
            let answer = PathBuf::from(answer);
            let part = answer.with_extension("part");
            fs::write(&part, found).unwrap();
            return fs::rename(part, answer).unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let this = env::current_exe().unwrap();
        let mut own = conhost();
        own.arg(&this);
        let mut hidden = Command::new(&this);
        hidden.creation_flags(CREATE_NO_WINDOW);
        for (name, mut command, want) in [
            ("own", own, "true false"),
            ("hidden", hidden, "false false"),
        ] {
            let answer = dir.path().join(name);
            command.args([WINDOW_TEST, "--exact"]).env(ANSWER, &answer);
            let start = Instant::now();
            let well = ends(command.spawn().unwrap());
            let ran = start.elapsed();
            let got = answer_in(&answer);
            assert_eq!(
                got.as_deref(),
                Some(want),
                "{name} (None: no answer); the started process ended well: {well}, after {ran:?}"
            );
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
        assert_eq!(clipboard_text(1024).unwrap(), text);
        let refused = clipboard_text(8).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::FileTooLarge);
    }

    #[test]
    fn a_text_over_the_limit_is_not_read() {
        assert_eq!(units_within(8, 8).unwrap(), 4);
        assert_eq!(units_within(0, 8).unwrap(), 0);
        let refused = units_within(9, 8).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::FileTooLarge);
    }

    #[test]
    fn the_text_ends_at_its_zero() {
        let units: Vec<u16> = "да\0rest".encode_utf16().collect();
        assert_eq!(text_of(&units), "да");
        assert_eq!(text_of(&units[..2]), "да");
        assert_eq!(text_of(&[]), "");
    }
}
