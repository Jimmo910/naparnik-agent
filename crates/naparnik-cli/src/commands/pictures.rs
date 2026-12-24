//! Whether a path that the user typed or dropped on the window is a picture file: the interface
//! then says that the service does not take pictures. Only the first bytes of the file are read.

use std::path::PathBuf;

use naparnik_core::config::expand_home;
use naparnik_core::sandbox::home_dir;
use naparnik_tools::fs::is_picture_file;

/// One of `paths`, relative to `root`, is an existing picture. The files may be on a slow disk.
pub(super) async fn any(root: PathBuf, paths: Vec<String>) -> bool {
    let look = move || {
        let home = home_dir();
        let mut files = paths
            .iter()
            .flat_map(|path| readings(path))
            .filter_map(|path| expand_home(&path, home.as_deref()));
        files.any(|path| is_picture_file(&root.join(path)))
    };
    tokio::task::spawn_blocking(look).await.unwrap_or(false)
}

/// What a dropped path may stand for: as it is, as a `file://` address, and with a backslash
/// before each special character, as terminals write it for a shell.
fn readings(path: &str) -> Vec<PathBuf> {
    let mut readings = vec![PathBuf::from(path)];
    if let Some(address) = path.strip_prefix("file://") {
        let path = percent_decoded(address);
        // `file:///C:/a.png` on Windows.
        let slashes: &[char] = if cfg!(windows) { &['/'] } else { &[] };
        readings.push(PathBuf::from(path.trim_start_matches(slashes)));
    } else if cfg!(not(windows)) && path.contains('\\') {
        readings.push(PathBuf::from(unescaped(path)));
    }
    readings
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[tokio::test]
    async fn only_an_existing_picture_counts() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::write(root.join("my shot.png"), b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
        fs::write(root.join("text.png"), "not a picture").unwrap();
        let found = |path: &str| any(root.clone(), vec!["none.png".into(), path.into()]);
        assert!(found("my shot.png").await);
        let full = root.join("my shot.png");
        assert!(found(full.to_str().unwrap()).await);
        for path in ["text.png", "/find logo.png", "", "~/no such/a.png"] {
            assert!(!found(path).await, "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_dropped_path_is_read_as_the_terminal_writes_it() {
        for (path, meant) in [
            ("file:///tmp/my%20shot%d0%96.png", "/tmp/my shotЖ.png"),
            ("file:///tmp/100%.png", "/tmp/100%.png"),
            (r"/tmp/my\ shot\(1\).png", "/tmp/my shot(1).png"),
        ] {
            assert_eq!(readings(path).last(), Some(&PathBuf::from(meant)));
        }
    }
}
