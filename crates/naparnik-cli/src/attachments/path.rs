//! Paths from the terminal, including file managers' URLs. Never use the shell.

use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::config::expand_home;
use naparnik_core::sandbox::home_dir;
use naparnik_core::slash::files;

use super::text;

/// The system call can outlive the wait for metadata. Only the task
/// waiting here can return a result to the terminal.
pub(crate) async fn inspect(path: &str) -> Result<String, &'static str> {
    let path = path.to_owned();
    let check = tokio::task::spawn_blocking(move || offered_name(&path));
    with_deadline(check, Duration::from_secs(3)).await
}

async fn with_deadline(
    mut check: tokio::task::JoinHandle<Result<String, &'static str>>,
    limit: Duration,
) -> Result<String, &'static str> {
    match tokio::time::timeout(limit, &mut check).await {
        Ok(result) => result.unwrap_or(Err(files::text::PATH_UNAVAILABLE)),
        Err(_) => {
            // Cancel queued work that has not yet entered the filesystem.
            check.abort();
            Err(files::text::PATH_TIMEOUT)
        }
    }
}

fn offered_name(paste: &str) -> Result<String, &'static str> {
    #[cfg(windows)]
    let local_drive = naparnik_winsandbox::local_drive;
    #[cfg(not(windows))]
    let local_drive = |_| false;
    offer_with(paste, local_drive, |path| {
        path.symlink_metadata().map(|metadata| metadata.is_file())
    })
}

/// The prompt shows the network location before the user selects the file.
pub(crate) fn offer_with(
    paste: &str,
    local_drive: impl FnOnce(u8) -> bool,
    regular: impl FnOnce(&Path) -> std::io::Result<bool>,
) -> Result<String, &'static str> {
    let missing = files::text::PATH_UNAVAILABLE;
    let input = files::dropped(paste).ok_or(missing)?;
    let path = resolve(input).map_err(|_| missing)?;
    let name = path.to_str().ok_or(missing)?;
    if !path.is_absolute() || files::device_path(name) {
        return Err(missing);
    }
    if cfg!(windows)
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(device_name)
    {
        return Err(files::text::NOT_REGULAR);
    }
    if !local_path(name, local_drive) {
        return Ok(name.to_owned());
    }
    if !regular(&path).map_err(|_| missing)? {
        return Err(files::text::NOT_REGULAR);
    }
    Ok(naparnik_api::attachment_filename(name).to_owned())
}

fn local_path(name: &str, local_drive: impl FnOnce(u8) -> bool) -> bool {
    if !cfg!(windows) {
        return true;
    }
    let plain = name.strip_prefix(r"\\?\").unwrap_or(name);
    match plain.as_bytes() {
        [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic() => local_drive(*letter),
        _ => false,
    }
}

fn device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || matches!(
        stem.as_bytes(),
        [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
    )
}

pub(crate) fn display_name(input: &str) -> String {
    let path = resolve(input).ok();
    let name = path.as_deref().and_then(Path::to_str).unwrap_or(input);
    #[cfg(windows)]
    if Path::new(name).is_absolute() && !local_path(name, naparnik_winsandbox::local_drive) {
        return name.to_owned();
    }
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
        let waiting = tokio::spawn(std::future::pending());
        assert_eq!(
            with_deadline(waiting, Duration::ZERO).await,
            Err(files::text::PATH_TIMEOUT)
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn a_double_slash_still_requires_a_regular_file() {
        let name = offer_with("//docs/a.pdf", |_| panic!(), |_| Ok(false));
        assert_eq!(name, Err(files::text::NOT_REGULAR));
    }

    #[cfg(windows)]
    #[test]
    fn a_share_is_offered_by_name_for_the_user_to_choose() {
        for input in [
            "//disk.invalid/docs/scan.pdf",
            "file:////disk.invalid/docs/scan.pdf",
            "file://localhost/%2Fdisk.invalid/docs/scan.pdf",
        ] {
            let name = offer_with(input, |_| panic!(), |_| panic!());
            assert_eq!(name.as_deref(), Ok("//disk.invalid/docs/scan.pdf"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn file_selection_uses_the_resolved_drive_and_display_name() {
        for input in [
            r"Z:\docs\my scan.pdf",
            r#""Z:\docs\my scan.pdf""#,
            "file:///Z:/docs/my%20scan.pdf",
        ] {
            let name = offer_with(
                input,
                |letter| {
                    assert_eq!(letter, b'Z');
                    false
                },
                |_| panic!(),
            );
            let name = name.unwrap();
            assert!(name.starts_with("Z:") && name.ends_with("my scan.pdf"));
        }
        let path = r"\\disk.invalid\docs\scan.pdf";
        let name = offer_with(path, |_| panic!(), |_| panic!());
        assert_eq!(name.as_deref(), Ok(path));
        assert_eq!(display_name(path), path);
        let path = "\\\\disk.invalid\\docs\u{2066}\\scan.pdf";
        let name = offer_with(path, |_| panic!(), |_| panic!()).unwrap();
        assert!(files::text::offer(&name).contains(r"\\disk.invalid\docs\x2066\scan.pdf"));
    }

    #[test]
    fn windows_devices_are_distinct_from_regular_names() {
        for name in ["CON.png", "nul.pdf", "LPT1.jpg", "COM2.png"] {
            assert!(device_name(name));
        }
        assert!(!device_name("console.png"));
    }

    #[test]
    fn the_entire_name_must_be_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let file = dir.path().join("v1.2 final.report.pdf");
        std::fs::write(&file, b"sample").unwrap();
        let request = format!("{} найди отчёт.docx", folder.display());
        assert_eq!(offered_name(&request), Err(files::text::PATH_UNAVAILABLE));
        assert_eq!(
            offered_name(file.to_str().unwrap()).as_deref(),
            Ok("v1.2 final.report.pdf")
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
        for (name, why) in [
            ("missing.png", files::text::PATH_UNAVAILABLE),
            ("link.png", files::text::NOT_REGULAR),
            ("folder.pdf", files::text::NOT_REGULAR),
            ("file.csv", files::text::PATH_UNAVAILABLE),
        ] {
            assert_eq!(
                offered_name(&format!("'{}'", dir.path().join(name).display())),
                Err(why)
            );
        }
        for paste in [
            file.display().to_string(),
            file.display().to_string().replace(' ', r"\ "),
            format!("'{}'", file.display()),
            format!("file://{}", file.display().to_string().replace(' ', "%20")),
            format!("'{}'", file.display().to_string().replace(' ', r"\ ")),
        ] {
            assert_eq!(offered_name(&paste).as_deref(), Ok("photo 1.png"));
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
            assert_eq!(offered_name(&paste).as_deref(), Ok(name));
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
