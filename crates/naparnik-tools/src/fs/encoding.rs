//! Text encodings of files: detection on read, the same encoding, BOM and line ending on write.

use std::time::Duration;

use encoding_rs::{UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1251};
use naparnik_core::tool::{LineEnding, TextEncoding};
use similar::{ChangeTag, TextDiff};

/// How much of the start of a file is checked for NUL bytes.
pub(super) const BINARY_PROBE: usize = 8 * 1024;

const BOM_UTF8: &[u8] = &[0xEF, 0xBB, 0xBF];
const BOM_UTF16LE: &[u8] = &[0xFF, 0xFE];
const BOM_UTF16BE: &[u8] = &[0xFE, 0xFF];
/// Time limit for the line diff that restores mixed line endings (a slower diff is coarser, not
/// wrong).
const ENDINGS_DIFF_TIMEOUT: Duration = Duration::from_secs(2);

/// A decoded file: text with `\n` line ends plus what is needed to write it back the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decoded {
    pub text: String,
    pub encoding: TextEncoding,
    pub bom: bool,
    /// The majority line ending.
    pub line_ending: LineEnding,
    /// One entry per `\n` of `text`: `true` if the file had `\r\n` there.
    pub line_ends: Vec<bool>,
    /// Some bytes were not valid in the encoding and were replaced with U+FFFD: writing the text
    /// back would destroy them.
    pub had_errors: bool,
}

impl Decoded {
    /// The file mixes `\n` and `\r\n` line endings.
    pub fn mixed_endings(&self) -> bool {
        self.line_ends.iter().any(|&crlf| crlf) && self.line_ends.iter().any(|&crlf| !crlf)
    }
}

/// The file is binary (NUL bytes near the start and no UTF-16 BOM).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Binary;

/// Detection order: BOM (UTF-8, UTF-16 LE/BE) -> NUL bytes mean binary -> valid UTF-8 ->
/// Windows-1251.
pub(crate) fn decode(bytes: &[u8]) -> Result<Decoded, Binary> {
    let ((raw, had_errors), encoding, bom) = if let Some(rest) = bytes.strip_prefix(BOM_UTF8) {
        (
            UTF_8.decode_without_bom_handling(rest),
            TextEncoding::Utf8,
            true,
        )
    } else if let Some(rest) = bytes.strip_prefix(BOM_UTF16LE) {
        (
            UTF_16LE.decode_without_bom_handling(rest),
            TextEncoding::Utf16Le,
            true,
        )
    } else if let Some(rest) = bytes.strip_prefix(BOM_UTF16BE) {
        (
            UTF_16BE.decode_without_bom_handling(rest),
            TextEncoding::Utf16Be,
            true,
        )
    } else if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return Err(Binary);
    } else if let Ok(text) = std::str::from_utf8(bytes) {
        ((text.into(), false), TextEncoding::Utf8, false)
    } else {
        (
            WINDOWS_1251.decode_without_bom_handling(bytes),
            TextEncoding::Windows1251,
            false,
        )
    };
    let raw_bytes = raw.as_bytes();
    let line_ends: Vec<bool> = raw
        .match_indices('\n')
        .map(|(i, _)| i > 0 && raw_bytes[i - 1] == b'\r')
        .collect();
    let crlf = line_ends.iter().filter(|&&crlf| crlf).count();
    let lf_only = line_ends.len() - crlf;
    let line_ending = if crlf > lf_only {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    };
    let text = if crlf > 0 {
        raw.replace("\r\n", "\n")
    } else {
        raw.into_owned()
    };
    Ok(Decoded {
        text,
        encoding,
        bom,
        line_ending,
        line_ends,
        had_errors,
    })
}

/// `new` (with `\n`) with the line endings to write back over a file that had `old` (with
/// `\n`) and `old_ends` (see [`Decoded::line_ends`]): lines the change kept keep their own
/// ending, new and changed lines take `default`. The result goes to [`encode`] with
/// [`LineEnding::Lf`] (no further conversion).
pub(super) fn restore_line_endings(
    old: &str,
    old_ends: &[bool],
    new: &str,
    default: LineEnding,
) -> String {
    let default_crlf = default == LineEnding::CrLf;
    let diff = TextDiff::configure()
        .timeout(ENDINGS_DIFF_TIMEOUT)
        .diff_lines(old, new);
    let mut out = String::with_capacity(new.len() + new.len() / 8);
    for change in diff.iter_all_changes() {
        let crlf = match change.tag() {
            ChangeTag::Delete => continue,
            ChangeTag::Equal => change
                .old_index()
                .and_then(|i| old_ends.get(i).copied())
                .unwrap_or(default_crlf),
            ChangeTag::Insert => default_crlf,
        };
        let line = change.value();
        match line.strip_suffix('\n') {
            Some(body) => {
                out.push_str(body);
                out.push_str(if crlf { "\r\n" } else { "\n" });
            }
            None => out.push_str(line),
        }
    }
    out
}

/// `\r\n` -> `\n` (the model's text and file text are compared in this form).
pub(super) fn to_lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// The character is not representable in the file's encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Unmappable;

/// Encodes `\n`-text back: line ending first, then the encoding with its BOM.
pub(super) fn encode(
    text: &str,
    encoding: TextEncoding,
    bom: bool,
    line_ending: LineEnding,
) -> Result<Vec<u8>, Unmappable> {
    let converted;
    let text = match line_ending {
        LineEnding::Lf => text,
        LineEnding::CrLf => {
            converted = to_lf(text).replace('\n', "\r\n");
            converted.as_str()
        }
    };
    let mut out = Vec::with_capacity(text.len() + 3);
    match encoding {
        TextEncoding::Utf8 => {
            if bom {
                out.extend_from_slice(BOM_UTF8);
            }
            out.extend_from_slice(text.as_bytes());
        }
        TextEncoding::Utf16Le => {
            if bom {
                out.extend_from_slice(BOM_UTF16LE);
            }
            text.encode_utf16()
                .for_each(|u| out.extend_from_slice(&u.to_le_bytes()));
        }
        TextEncoding::Utf16Be => {
            if bom {
                out.extend_from_slice(BOM_UTF16BE);
            }
            text.encode_utf16()
                .for_each(|u| out.extend_from_slice(&u.to_be_bytes()));
        }
        TextEncoding::Windows1251 => {
            let (bytes, _, unmappable) = WINDOWS_1251.encode(text);
            if unmappable {
                return Err(Unmappable);
            }
            out.extend_from_slice(&bytes);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_encodings_and_line_endings() {
        let d = decode("при\u{432}ет\n".as_bytes()).unwrap();
        assert_eq!(
            (d.encoding, d.bom, d.line_ending),
            (TextEncoding::Utf8, false, LineEnding::Lf)
        );
        let d = decode(b"\xEF\xBB\xBFa\r\nb\r\nc\n").unwrap();
        assert_eq!(
            (d.text.as_str(), d.encoding, d.bom, d.line_ending),
            ("a\nb\nc\n", TextEncoding::Utf8, true, LineEnding::CrLf)
        );
        let d = decode(b"\xCF\xF0\xE8\xE2\xE5\xF2").unwrap();
        assert_eq!(
            (d.text.as_str(), d.encoding),
            ("Привет", TextEncoding::Windows1251)
        );
        let d = decode(b"\xFE\xFF\x04\x1F\x00\n").unwrap();
        assert_eq!(
            (d.text.as_str(), d.encoding, d.bom),
            ("П\n", TextEncoding::Utf16Be, true)
        );
        let d = decode(b"\xFF\xFE\x1F\x04\r\x00\n\x00").unwrap();
        assert_eq!(
            (d.text.as_str(), d.encoding, d.line_ending),
            ("П\n", TextEncoding::Utf16Le, LineEnding::CrLf)
        );
        assert_eq!(decode(b"ab\0cd"), Err(Binary));
        // NUL after the probe window does not make a file binary.
        let mut late = vec![b'a'; BINARY_PROBE];
        late.push(0);
        assert!(decode(&late).is_ok());
    }

    #[test]
    fn encodes_back_byte_for_byte() {
        let samples: [&[u8]; 5] = [
            b"\xEF\xBB\xBFa\r\nb\r\n",
            b"\xCF\xF0\xE8\xE2\xE5\xF2\r\n",
            b"\xFF\xFE\x1F\x04\r\x00\n\x00",
            b"\xFE\xFF\x04\x1F\x00\n",
            "x\ny\n".as_bytes(),
        ];
        for raw in samples {
            let d = decode(raw).unwrap();
            assert_eq!(
                encode(&d.text, d.encoding, d.bom, d.line_ending).unwrap(),
                raw
            );
        }
        assert_eq!(
            encode("🙂", TextEncoding::Windows1251, false, LineEnding::Lf),
            Err(Unmappable)
        );
    }

    #[test]
    fn decoding_errors_are_flagged() {
        assert!(!decode(b"plain\n").unwrap().had_errors);
        assert!(!decode(b"\xCF\xF0\xE8").unwrap().had_errors);
        assert!(decode(b"\xEF\xBB\xBFok \xFF\n").unwrap().had_errors);
        assert!(decode(b"\xFF\xFEa\x00b").unwrap().had_errors);
        assert!(decode(b"\xFE\xFF\xD8\x00\x00a").unwrap().had_errors);
    }

    #[test]
    fn mixed_line_endings_survive_a_change() {
        let d = decode(b"one\r\ntwo\r\nthree\nfour\r\n").unwrap();
        assert_eq!(d.line_ends, [true, true, false, true]);
        assert!(d.mixed_endings());
        assert_eq!(d.line_ending, LineEnding::CrLf);
        let new = d.text.replace("two\n", "TWO\nadded\n");
        assert_eq!(
            restore_line_endings(&d.text, &d.line_ends, &new, d.line_ending),
            "one\r\nTWO\r\nadded\r\nthree\nfour\r\n"
        );
        // No final newline; the default for new lines is LF here.
        let d = decode(b"a\nb\r\nc").unwrap();
        assert_eq!(d.line_ending, LineEnding::Lf);
        let new = "a\nb\nx\nc";
        assert_eq!(
            restore_line_endings(&d.text, &d.line_ends, new, d.line_ending),
            "a\nb\r\nx\nc"
        );
        assert!(!decode(b"a\r\nb\r\n").unwrap().mixed_endings());
        assert!(!decode(b"a\nb\n").unwrap().mixed_endings());
    }
}
