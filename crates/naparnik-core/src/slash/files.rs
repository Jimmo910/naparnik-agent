//! Attachment commands are for the user's terminal only. A pasted path is a candidate,
//! never an instruction to read or upload anything.
use super::{COMMANDS, Catalog, Command, parse_with, unquoted};
use crate::names::key;

pub mod text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileCommand {
    Pick,
    Add(String),
    Clipboard,
    Remove(usize),
    Clear,
    BadNumber,
    List,
    Forget,
    BadList,
}

impl FileCommand {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Pick | Self::Add(_) | Self::Clipboard => "/attach",
            Self::Remove(_) | Self::Clear | Self::BadNumber => "/detach",
            Self::List | Self::Forget | Self::BadList => "/attachments",
        }
    }

    pub fn attach(arg: &str) -> Self {
        match arg.trim() {
            "" => Self::Pick,
            "--clipboard" => Self::Clipboard,
            path => Self::Add(unquoted(path).to_owned()),
        }
    }

    pub(super) fn detach(arg: &str) -> Self {
        if arg == "all" {
            return Self::Clear;
        }
        match arg.parse::<usize>().ok().and_then(|n| n.checked_sub(1)) {
            Some(index) => Self::Remove(index),
            None => Self::BadNumber,
        }
    }

    pub(super) fn list(arg: &str) -> Self {
        match arg {
            "" => Self::List,
            "forget" => Self::Forget,
            _ => Self::BadList,
        }
    }
}

pub fn supported(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, suffix)| {
        matches!(
            suffix.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "pdf" | "docx" | "xlsx"
        )
    })
}

fn absolute(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with("~/")
        || path.starts_with(r"~\")
        || path.starts_with("file://")
        || path.starts_with(r"\\")
        || matches!(path.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
}

/// Only a standalone Unix path. A space after a command name starts its arguments.
/// A file manager may escape spaces, or paste the name with literal spaces.
fn unix_path(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('/') else {
        return false;
    };
    let path = rest.replace(r"\ ", "");
    let first = path.split(' ').next().unwrap_or_default();
    first.contains(['/', '.']) && single_path(&path)
}

/// An unquoted path may contain spaces. Reject a second path or a request
/// that names both an input and an output file.
fn single_path(path: &str) -> bool {
    if path.starts_with(char::is_whitespace)
        || path.split(' ').skip(1).any(absolute)
        || path.contains('"')
        || path.chars().any(char::is_control)
    {
        return false;
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    if let Some((start, rest)) = name.split_once(' ')
        && let Some((_, suffix)) = start.rsplit_once('.')
        && !suffix.chars().all(|c| c.is_ascii_digit())
    {
        return !rest.contains('.');
    }
    true
}

/// Line endings belong to the draft, not the name used for the metadata check.
pub fn path_in_draft<'a>(text: &'a str, catalog: &Catalog) -> Option<&'a str> {
    let path = text.trim_start_matches(' ').trim_end_matches(['\r', '\n']);
    dropped(path)?;
    (!path.starts_with('/') || bare_path(path, catalog)).then_some(path)
}

/// A single word can be quoted or include spaces escaped by the file manager.
pub fn path_token(text: &str) -> bool {
    let raw = text.trim();
    unquoted(raw) != raw || !raw.replace(r"\ ", "").contains(char::is_whitespace)
}

/// A sentence beginning with an absolute path is text even on a command line.
pub fn slash_message(text: &str, catalog: &Catalog) -> bool {
    let line = text.trim();
    line.starts_with('/')
        && !path_token(line)
        && line
            .split_whitespace()
            .next()
            .is_some_and(|first| bare_path(first, catalog))
}

/// Only local names are eligible for immediate inspection on a marked paste.
pub fn check_on_paste(text: &str) -> bool {
    let path = unquoted(text.trim());
    if let Some(url) = path.strip_prefix("file://") {
        let address = url.strip_prefix("localhost").unwrap_or(url);
        return address
            .strip_prefix('/')
            .is_some_and(|rest| !rest.starts_with(['/', '\\', '%']));
    }
    !matches!(path.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..])
}

pub fn device_path(path: &str) -> bool {
    matches!(
        path.as_bytes(),
        [b'/' | b'\\', b'/' | b'\\', b'.', b'/' | b'\\', ..]
    )
}

/// Use the active command catalog, including project commands, skills and server prompts.
/// The caller must be handling the user's field. This function never touches the disk.
pub fn bare_path(text: &str, catalog: &Catalog) -> bool {
    if !unix_path(text) || !matches!(parse_with(text, catalog), Some(Command::Unknown(_))) {
        return false;
    }
    let word = text.split(' ').next().unwrap_or_default();
    let prefix = key(word.trim_start_matches('/'));
    let matches = |name: &str| key(name).starts_with(&prefix);
    !COMMANDS.iter().any(|c| c.name.starts_with(word))
        && !catalog.commands().any(|c| matches(&c.name))
        && !catalog.skills().any(|s| matches(&s.id))
        && !catalog.prompts().iter().any(|p| matches(&p.name))
}

pub fn dropped(text: &str) -> Option<&str> {
    let raw = text.trim();
    if device_path(unquoted(raw)) {
        return None;
    }
    if raw.starts_with('/') {
        return (unix_path(text) && supported(raw)).then_some(raw);
    }
    if raw.starts_with('!') || text.chars().any(char::is_control) {
        return None;
    }
    let path = unquoted(raw);
    if !absolute(path) || !supported(path) || path.contains('"') {
        return None;
    }
    if raw == path {
        return single_path(&path.replace(r"\ ", "")).then_some(path);
    }
    if raw.starts_with('\'') && path.contains('\'') {
        return None;
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_token_can_include_quoted_and_escaped_spaces() {
        for path in [
            r"C:\docs\one.pdf",
            r#""C:\my docs\a.pdf""#,
            "'/docs/a b.png'",
            r"/a\ b.png ",
        ] {
            assert!(path_token(path));
        }
        for line in [
            "/docs/project найди отчёт.docx",
            r"C:\docs\my scan.pdf",
            "~/a.pdf b",
        ] {
            assert!(!path_token(line));
        }
        for path in [
            r"\\.\pipe\name.png",
            r#""\\.\pipe\name.png""#,
            "//./pipe/name.png",
        ] {
            assert_eq!(dropped(path), None);
        }
    }

    #[test]
    fn a_single_full_path_is_a_candidate() {
        let catalog = Catalog::default();
        assert_eq!(
            path_in_draft("  /docs/file.pdf\r\n", &catalog),
            Some("/docs/file.pdf")
        );
        assert_eq!(
            path_in_draft("/docs/one.pdf\n/docs/two.pdf", &catalog),
            None
        );
        assert_eq!(path_in_draft("/attach a.pdf\n", &catalog), None);
        for path in [
            "/d/a.PDF",
            "file:///d/a%20b.docx",
            "~/x.xlsx",
            r"C:\my docs\a.jpeg",
            r"\\disk.invalid\dir\a.gif",
            "/x/a.webp",
        ] {
            assert_eq!(dropped(&format!("'{path}' ")), Some(path));
        }
        let escaped = r"~/my\ shot.png";
        assert_eq!(dropped(escaped), Some(escaped));
        for path in [
            r"C:\my docs\scan 1.pdf",
            r"C:\docs\v1.2 final.report.pdf",
            "/docs/v1.2 final.report.pdf",
            r"\\disk.invalid\docs\my scan.pdf",
            "C:/my docs/scan 1.pdf",
            "~/my docs/scan 1.pdf",
        ] {
            assert_eq!(dropped(path), Some(path));
            assert_eq!(dropped(&format!("\"{path}\" ")), Some(path));
        }
        for file in [
            "/d/a.png",
            "/d/a b.png",
            r"/d/a\ b.png",
            "/a.xlsx",
            "/v1.2 docs/a.png",
            "/d/Screenshot 2026-01-01 at 10.32.17\u{202f}AM.png",
            "/d/Screenshot\\ 2026-01-01\\ at\\ 10.32.17\u{202f}PM.png",
        ] {
            assert!(bare_path(file, &Catalog::default()));
            assert_eq!(dropped(file), Some(file));
        }
        for text in [
            "",
            "see /d/a.png",
            "!open ~/a.png",
            "/my-command docs/spec.pdf",
            "/d/in.csv сделай out.xlsx",
            "~/in.csv сделай out.xlsx",
            r"C:\data\in.csv преобразуй в out.xlsx",
            r"C:\data\a.png C:\data\b.png",
            r"C:\data\a.png /d/b.png",
            r#""C:\a.png" "C:\b.pdf""#,
            r"~/a.pdf !echo test.pdf",
            "~/one.png ~/two.png",
            "'~/one.png' '~/two.png'",
            "~/a.png\n",
            "~/a.bmp",
            "@/d/a.png",
            "a.png",
            "/one.png /two.jpg",
            "/one.pdf\n/two.pdf",
            r#""/one.png" "/two.png""#,
            "/tmp/a.bmp",
            "/attach /x.png",
            "/rename a.pdf",
        ] {
            assert_eq!(dropped(text), None, "{text}");
        }
    }
}
