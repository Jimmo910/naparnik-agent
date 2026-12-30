//! The Windows calls of the command sandbox (`docs/ARCHITECTURE.md`, "Песочница команд"): the one
//! crate of the workspace that may use `unsafe`. Its interface is safe; what to allow and what to
//! deny is decided in `naparnik_core::sandbox::windows`. On other systems the crate is empty.
//!
//! - [`apply`], [`is_set`], [`is_open`], [`close_if_open`], [`remove`], [`sddl`], [`can_change`],
//!   [`is_about_label`]: the access list (DACL) and the integrity label of a file or directory.
//! - [`hold`]: a directory that cannot be renamed or removed while we have it open.
//! - [`volume`]: whether a path lies on a volume with access lists.
//! - [`names`]: how many names a file has; for the settings of a git repository, here because of `unsafe`.
//! - [`run`]: a program under a write-restricted copy of our token at the low integrity level, with only its
//!   standard handles.
//! - [`protect_this_process`]: other processes of the user cannot read our memory any more.
//! - [`plain_characters`]: what the keys of the keyboard type; for the terminal UI, not the sandbox (it is here
//!   because of `unsafe`).
//! - [`in_console_window`], [`in_pseudo_console`], [`clipboard_text`]: whether the console draws its own window
//!   or another terminal shows it, and the text of the clipboard; for the terminal UI, here for the same reason.
//! - [`user_text`], [`user_number`], [`user_bytes`]: values of the user's registry; for the proxy settings, here for the same reason.

#[cfg(any(windows, test))]
mod acl;
#[cfg(windows)]
pub mod ancestry;
#[cfg(windows)]
mod console;
#[cfg(windows)]
pub mod console_keys;
#[cfg(windows)]
mod files;
#[cfg(windows)]
mod keyboard;
#[cfg(any(windows, test))]
mod label;
#[cfg(windows)]
mod process;
#[cfg(windows)]
mod protect;
#[cfg(windows)]
mod registry;
#[cfg(windows)]
mod token;

#[cfg(windows)]
pub use acl::Rule;
#[cfg(windows)]
pub use console::{clipboard_text, console_input_waiting, in_console_window, in_pseudo_console};
#[cfg(windows)]
pub use files::{
    Volume, apply, can_change, close_if_open, hold, is_about_label, is_open, is_set, names, remove,
    same_file, sddl, volume,
};
#[cfg(windows)]
pub use keyboard::plain_characters;
#[cfg(windows)]
pub use process::{is_running, run};
#[cfg(windows)]
pub use protect::protect_this_process;
#[cfg(windows)]
pub use registry::{user_bytes, user_number, user_text};
#[cfg(windows)]
pub use token::restricted_by;

/// Check a drive letter in the local DOS device table.
#[cfg(windows)]
pub fn local_drive(letter: u8) -> bool {
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;

    if !letter.is_ascii_alphabetic() {
        return false;
    }
    let drive = [u16::from(letter.to_ascii_uppercase()), u16::from(b':'), 0];
    let mut target = [0u16; 512];
    // SAFETY: drive is zero-terminated and target holds the stated number of UTF-16 units.
    let size = unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    let first = target[..size as usize]
        .split(|&c| c == 0)
        .next()
        .unwrap_or_default();
    local_volume(&String::from_utf16_lossy(first))
}

#[cfg(windows)]
fn local_volume(device: &str) -> bool {
    device
        .strip_prefix(r"\Device\HarddiskVolume")
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(all(windows, test))]
#[test]
fn a_local_volume_has_a_numeric_device_id() {
    assert!(local_volume(r"\Device\HarddiskVolume42"));
    for name in ["", r"\Device\Mup", r"\Device\HarddiskVolume", r"\??\Z:"] {
        assert!(!local_volume(name));
    }
}

/// `text` as the zero-terminated UTF-16 the calls take; a zero inside is refused.
#[cfg(windows)]
fn wide(text: &std::ffi::OsStr) -> std::io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut out: Vec<u16> = text.encode_wide().collect();
    if out.contains(&0) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    out.push(0);
    Ok(out)
}
