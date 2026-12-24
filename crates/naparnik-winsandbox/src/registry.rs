//! Values of the user's part of the registry (`HKEY_CURRENT_USER`); nothing is written.
//!
//! `Ok(None)`: there is no such value, or no such key. Everything else that keeps a value from being read
//! is an error, also a value of another kind.

use std::ffi::OsStr;
use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_ROUTINE_FLAGS, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    RegGetValueW,
};

use crate::wide;

/// The text `name` of `key`.
pub fn user_text(key: &str, name: &str) -> io::Result<Option<String>> {
    let bytes = value(key, name, RRF_RT_REG_SZ)?;
    Ok(bytes.map(|bytes| {
        let (pairs, _) = bytes.as_chunks::<2>();
        let units = pairs.iter().map(|&pair| u16::from_le_bytes(pair));
        let text: Vec<u16> = units.take_while(|&unit| unit != 0).collect();
        String::from_utf16_lossy(&text)
    }))
}

/// The number `name` of `key`.
pub fn user_number(key: &str, name: &str) -> io::Result<Option<u32>> {
    let Some(bytes) = value(key, name, RRF_RT_REG_DWORD)? else {
        return Ok(None);
    };
    match <[u8; 4]>::try_from(bytes) {
        Ok(bytes) => Ok(Some(u32::from_le_bytes(bytes))),
        Err(_) => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// The bytes `name` of `key`.
pub fn user_bytes(key: &str, name: &str) -> io::Result<Option<Vec<u8>>> {
    value(key, name, RRF_RT_REG_BINARY)
}

/// The value as it is stored; `kind`: the only one that is taken.
fn value(key: &str, name: &str, kind: REG_ROUTINE_FLAGS) -> io::Result<Option<Vec<u8>>> {
    let (key, name) = (wide(OsStr::new(key))?, wide(OsStr::new(name))?);
    let mut size = 0_u32;
    // SAFETY: `key` and `name` end with a zero; without a buffer only `size` is written.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            kind,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut size,
        )
    };
    if !is_there(code)? {
        return Ok(None);
    }
    let room = usize::try_from(size).map_err(io::Error::other)?;
    let mut bytes = vec![0_u8; room];
    // SAFETY: as above, and `bytes` has room for `size` bytes; a value that has grown meanwhile is an
    // error, not a longer write.
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            kind,
            ptr::null_mut(),
            bytes.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if !is_there(code)? {
        return Ok(None);
    }
    bytes.truncate(usize::try_from(size).map_err(io::Error::other)?);
    Ok(Some(bytes))
}

/// Whether a call that ended with `code` found the value.
fn is_there(code: u32) -> io::Result<bool> {
    match code {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        _ => Err(io::Error::from_raw_os_error(code.cast_signed())),
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::{
        REG_BINARY, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RegDeleteTreeW, RegSetKeyValueW,
    };

    use super::*;

    /// A key of this test alone, gone with it.
    struct Key(String);

    impl Key {
        fn new() -> Self {
            Self(format!(
                r"Software\naparnik registry test {}",
                std::process::id()
            ))
        }

        fn set(&self, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) {
            let key = wide(OsStr::new(&self.0)).unwrap();
            let name = wide(OsStr::new(name)).unwrap();
            let size = u32::try_from(data.len()).unwrap();
            // SAFETY: `key` and `name` end with a zero; `data` has `size` bytes.
            let code = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    kind,
                    data.as_ptr().cast(),
                    size,
                )
            };
            assert_eq!(code, ERROR_SUCCESS);
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            let key = wide(OsStr::new(&self.0)).unwrap();
            // SAFETY: `key` ends with a zero and names the key of this test.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
        }
    }

    #[test]
    fn values_are_read_and_a_missing_one_is_no_error() {
        let key = Key::new();
        let text = "прокси.example.com:3128;<local>";
        let units = wide(OsStr::new(text)).unwrap();
        let data: Vec<u8> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        key.set("text", REG_SZ, &data);
        key.set("empty", REG_SZ, &[0, 0]);
        key.set("number", REG_DWORD, &0x0102_0304_u32.to_le_bytes());
        key.set("bytes", REG_BINARY, &[0x46, 0, 9]);
        let name = key.0.as_str();
        assert_eq!(user_text(name, "text").unwrap().as_deref(), Some(text));
        assert_eq!(user_text(name, "empty").unwrap().as_deref(), Some(""));
        assert_eq!(user_number(name, "number").unwrap(), Some(0x0102_0304));
        assert_eq!(user_bytes(name, "bytes").unwrap(), Some(vec![0x46, 0, 9]));

        // Not there.
        assert_eq!(user_text(name, "missing").unwrap(), None);
        assert_eq!(user_number(name, "missing").unwrap(), None);
        assert_eq!(user_bytes(name, "missing").unwrap(), None);
        let below = format!(r"{name}\missing");
        assert_eq!(user_text(&below, "text").unwrap(), None);

        // There, but not what was asked for.
        assert!(user_text(name, "number").is_err());
        assert!(user_number(name, "text").is_err());
        assert!(user_bytes(name, "number").is_err());
        assert!(user_text("a\0b", "x").is_err());
    }
}
