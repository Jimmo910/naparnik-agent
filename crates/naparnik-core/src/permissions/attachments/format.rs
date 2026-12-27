//! Identify a format by its header and structure. The server still has to decode the file.

use super::{AttachmentKind, Refusal, office};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Png,
    Jpeg,
    Webp,
    Gif,
    Pdf,
    Docx,
    Xlsx,
}

impl Format {
    pub(super) fn detect(filename: &str, bytes: &[u8]) -> Result<Self, Refusal> {
        let (_, suffix) = filename.rsplit_once('.').ok_or(Refusal::Format)?;
        match suffix.to_ascii_lowercase().as_str() {
            "png" if png(bytes) => Ok(Self::Png),
            "jpg" | "jpeg" if jpeg(bytes) => Ok(Self::Jpeg),
            "webp" if webp(bytes) => Ok(Self::Webp),
            "gif" if gif(bytes) => Ok(Self::Gif),
            "pdf" if pdf(bytes) => Ok(Self::Pdf),
            "docx" if office::kind(bytes) == Some(Self::Docx) => Ok(Self::Docx),
            "xlsx" if office::kind(bytes) == Some(Self::Xlsx) => Ok(Self::Xlsx),
            _ => Err(Refusal::Format),
        }
    }

    pub(super) fn kind(self) -> AttachmentKind {
        match self {
            Self::Png | Self::Jpeg | Self::Webp | Self::Gif => AttachmentKind::Image,
            Self::Pdf | Self::Docx | Self::Xlsx => AttachmentKind::Document,
        }
    }
}

fn png(bytes: &[u8]) -> bool {
    bytes.len() >= 29
        && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        && bytes[16..20] != [0; 4]
        && bytes[20..24] != [0; 4]
}

fn jpeg(bytes: &[u8]) -> bool {
    let [0xff, 0xd8, 0xff, 0xc0..=0xfe, hi, lo, ..] = bytes else {
        return false;
    };
    let length = u16::from_be_bytes([*hi, *lo]) as usize;
    length >= 2 && length + 4 <= bytes.len()
}

fn webp(bytes: &[u8]) -> bool {
    bytes.len() >= 20
        && bytes.starts_with(b"RIFF")
        && bytes[8..12] == *b"WEBP"
        && bytes[4..8] == ((bytes.len() - 8) as u32).to_le_bytes()
        && matches!(&bytes[12..16], b"VP8 " | b"VP8L" | b"VP8X")
}

fn gif(bytes: &[u8]) -> bool {
    bytes.len() >= 13
        && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
        && bytes[6..8] != [0; 2]
        && bytes[8..10] != [0; 2]
        && bytes[6..13].contains(&0)
}

fn pdf(bytes: &[u8]) -> bool {
    let start = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .trim_ascii_start();
    let Some(header) = start.strip_prefix(b"%PDF-") else {
        return false;
    };
    if !matches!(
        header,
        [b'1' | b'2', b'.', b'0'..=b'9', b'\r' | b'\n' | b' ', ..]
    ) {
        return false;
    }
    let tail = &bytes[bytes.len().saturating_sub(2048)..];
    let Some(end) = tail.trim_ascii_end().strip_suffix(b"%%EOF") else {
        return false;
    };
    let Some(at) = end.windows(9).rposition(|s| s == b"startxref") else {
        return false;
    };
    let offset = end[at + 9..].trim_ascii();
    !offset.is_empty() && offset.iter().all(u8::is_ascii_digit)
}
