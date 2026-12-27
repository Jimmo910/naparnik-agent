//! Attachment commands are for the user's terminal only. A pasted path is a candidate,
//! never an instruction to read or upload anything.
use super::unquoted;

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

pub fn dropped(text: &str) -> Option<&str> {
    let raw = text.trim();
    if raw.starts_with(['/', '!']) || text.chars().any(char::is_control) {
        return None;
    }
    let path = unquoted(raw);
    if !absolute(path) || !supported(path) || path.contains('"') {
        return None;
    }
    // Only one shell word. Never infer a file from the beginning and end of a sentence.
    if raw == path {
        if path.replace(r"\ ", "").contains(char::is_whitespace) {
            return None;
        }
    } else if raw.starts_with('\'') && path.contains('\'') {
        return None;
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_full_path_is_a_candidate() {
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
        for text in [
            "",
            "see /d/a.png",
            "/d/a.png",
            "!open ~/a.png",
            "/my-command docs/spec.pdf",
            "~/in.csv сделай out.xlsx",
            r"C:\data\in.csv преобразуй в out.xlsx",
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
