//! Identify a format by its header and structure. The server still has to decode the file.

use super::{AttachmentKind, Reason, Refusal, office};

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
        if bytes.is_empty() {
            return Err(Refusal::new(filename, Reason::Empty));
        }
        let suffix = filename.rsplit_once('.').map_or("", |(_, ext)| ext);
        let expected = match suffix.to_ascii_lowercase().as_str() {
            "png" => Self::Png,
            "jpg" | "jpeg" => Self::Jpeg,
            "webp" => Self::Webp,
            "gif" => Self::Gif,
            "pdf" => Self::Pdf,
            "docx" => Self::Docx,
            "xlsx" => Self::Xlsx,
            _ => return Err(Refusal::new(filename, Reason::Unsupported)),
        };
        let (valid, signature) = match expected {
            Self::Png => (png(bytes), bytes.starts_with(b"\x89PNG")),
            Self::Jpeg => (jpeg(bytes), bytes.starts_with(b"\xff\xd8")),
            Self::Gif => (gif(bytes), bytes.starts_with(b"GIF8")),
            Self::Webp => (webp(bytes), bytes.get(8..12) == Some(b"WEBP".as_slice())),
            Self::Pdf => (pdf(bytes), pdf_start(bytes).starts_with(b"%PDF-")),
            Self::Docx | Self::Xlsx => {
                let package = office::kind(bytes);
                (
                    package == Some(expected),
                    package.is_none()
                        && bytes.starts_with(b"PK\x03\x04")
                        && !office::has_directory(bytes),
                )
            }
        };
        if valid {
            Ok(expected)
        } else if signature {
            Err(Refusal::new(filename, Reason::Damaged))
        } else {
            Err(Refusal::new(filename, Reason::Mismatch))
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

fn pdf_start(bytes: &[u8]) -> &[u8] {
    bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .trim_ascii_start()
}

fn pdf(bytes: &[u8]) -> bool {
    let Some(header) = pdf_start(bytes).strip_prefix(b"%PDF-") else {
        return false;
    };
    if !matches!(header, [b'1' | b'2', b'.', b'0'..=b'9', ..]) {
        return false;
    }
    // Generators can pad a report well beyond the tail window. A short trailer can
    // also follow the last revision, whose own cross-reference offset must be valid.
    let Some(last) = bytes
        .iter()
        .rposition(|b| *b != 0 && !b.is_ascii_whitespace())
    else {
        return false;
    };
    let tail = &bytes[(last + 1).saturating_sub(2048)..=last];
    let Some(marker) = tail.windows(5).rposition(|s| s == b"%%EOF") else {
        return false;
    };
    let end = &tail[..marker];
    let Some(at) = end.windows(9).rposition(|s| s == b"startxref") else {
        return false;
    };
    let offset = end[at + 9..].trim_ascii();
    !offset.is_empty() && offset.iter().all(u8::is_ascii_digit)
}
