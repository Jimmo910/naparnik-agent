//! Paths from the terminal, including file managers' URLs. Never use the shell.

use std::path::{Path, PathBuf};

use naparnik_core::config::expand_home;
use naparnik_core::sandbox::home_dir;

use super::text;

pub(crate) fn resolve(input: &str) -> Result<PathBuf, String> {
    let path = if let Some(url) = input.strip_prefix("file://") {
        let address = url.strip_prefix("localhost").unwrap_or(url);
        if !address.starts_with('/') {
            return Err(text::BAD_PATH.to_owned());
        }
        let path = percent_decoded(address);
        if cfg!(windows) && path.as_bytes().get(2) == Some(&b':') {
            path[1..].to_owned()
        } else {
            path
        }
    } else if cfg!(unix) && input.starts_with('/') && input.contains('\\') {
        unescaped(input)
    } else {
        input.to_owned()
    };
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err(text::BAD_PATH.to_owned());
    }
    expand_home(Path::new(&path), home_dir().as_deref()).ok_or_else(|| text::BAD_PATH.to_owned())
}

fn unescaped(path: &str) -> String {
    let mut out = String::new();
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        let c = if c == '\\' { chars.next() } else { Some(c) };
        out.extend(c);
    }
    out
}

/// `%20` is a space; what is no such code stays.
fn percent_decoded(address: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = address.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let digit = |at: usize| char::from(*after.get(at)?).to_digit(16);
        let code = (first == b'%').then(|| Some(digit(0)? * 16 + digit(1)?));
        match code.flatten().and_then(|code| u8::try_from(code).ok()) {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_path_is_read_as_the_terminal_writes_it() {
        for (path, meant) in [
            ("file:///tmp/my%20shot%d0%96.png", "/tmp/my shotЖ.png"),
            ("file:///tmp/100%.png", "/tmp/100%.png"),
            (r"/tmp/my\ shot\(1\).png", "/tmp/my shot(1).png"),
        ] {
            assert_eq!(resolve(path).unwrap(), PathBuf::from(meant));
        }
    }
}
