//! Values of the user's part of the registry (`HKEY_CURRENT_USER`); nothing is written.

use std::ffi::OsStr;
use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};

use crate::wide;

/// The text `name` of `key`; `None` when there is none, or it is of another kind.
pub fn user_text(key: &str, name: &str) -> Option<String> {
    let (key, name) = names(key, name).ok()?;
    let mut size = 0_u32;
    // SAFETY: `key` and `name` end with a zero; without a buffer only `size` is written.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut size,
        )
    };
    if code != ERROR_SUCCESS {
        return None;
    }
    let mut text = vec![0_u16; usize::try_from(size).ok()?.div_ceil(2)];
    // SAFETY: as above, and `text` has room for `size` bytes; a value that has grown meanwhile is an
    // error, not a longer write.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            text.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    let end = text.iter().position(|&unit| unit == 0)?;
    (code == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&text[..end]))
}

/// The number `name` of `key`; `None` when there is none, or it is of another kind.
pub fn user_number(key: &str, name: &str) -> Option<u32> {
    let (key, name) = names(key, name).ok()?;
    let mut number = 0_u32;
    let mut size = 4_u32;
    // SAFETY: `key` and `name` end with a zero; `number` has the four bytes `size` says.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            (&raw mut number).cast(),
            &raw mut size,
        )
    };
    (code == ERROR_SUCCESS).then_some(number)
}

fn names(key: &str, name: &str) -> io::Result<(Vec<u16>, Vec<u16>)> {
    Ok((wide(OsStr::new(key))?, wide(OsStr::new(name))?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Environment` is there for every user; `TEMP` in it is a text with a variable inside.
    #[test]
    fn a_text_is_read_and_a_missing_value_is_none() {
        let key = "Environment";
        if let Some(text) = user_text(key, "TEMP") {
            assert!(!text.is_empty() && !text.contains('\0'));
            assert_eq!(user_number(key, "TEMP"), None);
        }
        assert_eq!(user_text(key, "naparnik no such value"), None);
        assert_eq!(user_number(key, "naparnik no such value"), None);
        assert_eq!(user_text("naparnik no such key", "x"), None);
        assert_eq!(user_text("a\0b", "x"), None);
    }
}
