//! Paths from the terminal, including file managers' URLs. Never use the shell.

use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::config::expand_home;
use naparnik_core::sandbox::home_dir;

use super::text;

/// The system call can outlive the wait for a network drive. Only the task
/// waiting here can return a result to the terminal.
pub(crate) async fn inspect(path: &str) -> Result<Option<String>, tokio::time::error::Elapsed> {
    let path = path.to_owned();
    let check = tokio::task::spawn_blocking(move || offered_name(&path));
    with_deadline(check, Duration::from_secs(3)).await
}

async fn with_deadline(
    mut check: tokio::task::JoinHandle<Option<String>>,
    limit: Duration,
) -> Result<Option<String>, tokio::time::error::Elapsed> {
    match tokio::time::timeout(limit, &mut check).await {
        Ok(result) => Ok(result.ok().flatten()),
        Err(elapsed) => {
            // Cancel queued work that has not yet entered the filesystem.
            check.abort();
            Err(elapsed)
        }
    }
}

/// Check only metadata here. Reading the file still requires the user's selection
/// and the normal permission checks, including the separate outside-project question.
pub(crate) fn offered_name(paste: &str) -> Option<String> {
    let input = naparnik_core::slash::files::dropped(paste)?;
    let path = resolve(input).ok()?;
    if !path.is_absolute() || !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    Some(naparnik_api::attachment_filename(path.to_str()?).to_owned())
}

pub(crate) fn display_name(input: &str) -> String {
    let path = resolve(input).ok();
    let name = path.as_deref().and_then(Path::to_str).unwrap_or(input);
    naparnik_api::attachment_filename(name).to_owned()
}

pub(crate) fn resolve(input: &str) -> Result<PathBuf, String> {
    let path = if let Some(url) = input.strip_prefix("file://") {
        let address = url.strip_prefix("localhost").unwrap_or(url);
        if !address.starts_with('/') {
            return Err(text::BAD_PATH.to_owned());
        }
        let path = percent_decoded(&address.replace(r"\ ", " "));
        if cfg!(windows) && path.as_bytes().get(2) == Some(&b':') {
            path[1..].to_owned()
        } else {
            path
        }
    } else if cfg!(unix) && input.starts_with("~/") {
        input.replace(r"\ ", " ")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_slow_metadata_check_has_a_deadline() {
        let waiting = tokio::spawn(std::future::pending::<Option<String>>());
        assert!(with_deadline(waiting, Duration::ZERO).await.is_err());
    }

    #[test]
    fn the_entire_name_must_be_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("v1.2 final.report.pdf");
        std::fs::write(&file, b"sample").unwrap();
        let request = format!("{} найди отчёт.docx", folder.display());
        assert_eq!(offered_name(&request), None);
        assert_eq!(
            offered_name(file.to_str().unwrap()).as_deref(),
            Some("v1.2 final.report.pdf")
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_regular_files_with_a_supported_name_are_offered() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("photo 1.png");
        std::fs::write(&file, b"").unwrap();
        let link = dir.path().join("link.png");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        std::fs::create_dir(dir.path().join("folder.pdf")).unwrap();
        std::fs::write(dir.path().join("file.csv"), b"").unwrap();
        for name in ["missing.png", "link.png", "folder.pdf", "file.csv"] {
            assert_eq!(
                offered_name(&format!("'{}'", dir.path().join(name).display())),
                None
            );
        }
        for paste in [
            file.display().to_string(),
            file.display().to_string().replace(' ', r"\ "),
            format!("'{}'", file.display()),
            format!("file://{}", file.display().to_string().replace(' ', "%20")),
            format!("'{}'", file.display().to_string().replace(' ', r"\ ")),
        ] {
            assert_eq!(offered_name(&paste).as_deref(), Some("photo 1.png"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_screenshot_with_a_narrow_space_is_offered() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("v1.2 docs");
        std::fs::create_dir(&folder).unwrap();
        let name = "Screenshot 2026-01-01 at 10.32.17\u{202f}AM.png";
        let file = folder.join(name);
        std::fs::write(&file, b"").unwrap();
        let path = file.display().to_string();
        for paste in [path.replace(' ', r"\ "), path] {
            assert_eq!(offered_name(&paste).as_deref(), Some(name));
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
            assert_eq!(resolve(path).unwrap(), PathBuf::from(meant));
        }
    }
}
