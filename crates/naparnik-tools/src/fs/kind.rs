//! What a file is by its content: a PDF and a picture are told apart from text whatever the
//! extension says. The first letters of most formats are printable, so a text may begin with them
//! too: something that no text has must follow.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// How much of the start of a file is looked at.
const HEAD: u64 = 32;
/// The same for a file that begins like a PDF: its streams have NUL bytes, a text has none.
const PDF_HEAD: u64 = 64 * 1024;
/// How much of the end of such a file is searched for the place of its table of objects.
const PDF_TAIL: u64 = 2048;

/// How `read_file` treats a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Anything else, also a file that cannot be read: the reading itself says why.
    Text,
    Pdf,
    /// PNG, JPEG, GIF, WebP or BMP.
    Picture,
}

/// `path` is an existing picture file. Reads its first bytes only.
pub fn is_picture_file(path: &Path) -> bool {
    of(path) == Kind::Picture
}

/// The kind of the file `abs`. Only a regular file is opened: opening a FIFO would block.
pub(super) fn of(abs: &Path) -> Kind {
    if !fs::metadata(abs).is_ok_and(|meta| meta.is_file()) {
        return Kind::Text;
    }
    File::open(abs)
        .and_then(|mut file| look(&mut file))
        .unwrap_or(Kind::Text)
}

fn look(file: &mut (impl Read + Seek)) -> io::Result<Kind> {
    let head = at_most(file, HEAD)?;
    Ok(if is_picture(&head) {
        Kind::Picture
    } else if begins_like_pdf(&head) && is_pdf(file)? {
        Kind::Pdf
    } else {
        Kind::Text
    })
}

fn at_most(file: &mut impl Read, most: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// All these formats have a NUL byte in the first fields after their signature, in the sizes.
fn is_picture(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n") || (head.contains(&0) && has_picture_signature(head))
}

fn has_picture_signature(head: &[u8]) -> bool {
    head.starts_with(b"\xFF\xD8\xFF")
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP".as_slice()))
        || is_bmp(head)
}

/// Two letters are a short signature, so the header is checked: two reserved fields of zeros, then
/// the size of the next header, one of the few there are.
fn is_bmp(head: &[u8]) -> bool {
    head.starts_with(b"BM")
        && head.get(6..10) == Some([0; 4].as_slice())
        && matches!(
            head.get(14..18),
            Some([12 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0])
        )
}

/// `%PDF-1.7`.
fn begins_like_pdf(head: &[u8]) -> bool {
    head.starts_with(b"%PDF-")
        && matches!(head.get(5..8), Some([major, b'.', minor])
            if major.is_ascii_digit() && minor.is_ascii_digit())
}

/// Whether a file that begins like a PDF is one: it is not a text, or its end says where the
/// table of its objects is. A whole PDF has both or the second, a part of one mostly the first.
fn is_pdf(file: &mut (impl Read + Seek)) -> io::Result<bool> {
    file.rewind()?;
    if at_most(file, PDF_HEAD)?.contains(&0) {
        return Ok(true);
    }
    let size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(size.saturating_sub(PDF_TAIL)))?;
    Ok(names_table(&at_most(file, PDF_TAIL)?))
}

/// `startxref` and a number after it.
fn names_table(tail: &[u8]) -> bool {
    const KEY: &[u8] = b"startxref";
    let at = tail.windows(KEY.len()).rposition(|part| part == KEY);
    at.is_some_and(|at| {
        let number = tail[at + KEY.len()..].trim_ascii_start();
        number.first().is_some_and(u8::is_ascii_digit)
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn kind(bytes: &[u8]) -> Kind {
        look(&mut Cursor::new(bytes)).unwrap()
    }

    #[test]
    fn pictures_are_told_by_their_header() {
        let bmp = b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x02\0\0\0";
        for picture in [
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(),
            b"\xFF\xD8\xFF\xE0\0\x10JFIF",
            b"GIF87a\x01\0\x01\0\x80\0\0",
            b"GIF89a\x20\x03\x58\x02\xF7\0\0",
            b"RIFF\x24\0\0\0WEBPVP8 ",
            bmp,
        ] {
            assert_eq!(kind(picture), Kind::Picture, "{picture:?}");
        }
    }

    #[test]
    fn a_text_may_begin_like_another_format() {
        for text in [
            b"".as_slice(),
            b"%PDF",
            b"%PDF-1.7",
            b"BM",
            b"GIF",
            b"BMW and other cars are listed here",
            b"RIFF\x24\0\0\0WAVEfmt ",
            b"RIFF of WEBP files",
            b"GIF89a is the newer revision of GIF",
            b"text about %PDF-1.7",
            b"%PDF-format examples",
            b"%PDF-1.7 is the first line of a file, and startxref is near its end",
        ] {
            assert_eq!(kind(text), Kind::Text, "{text:?}");
        }
    }

    #[test]
    fn a_pdf_is_told_by_what_follows_its_header() {
        let far = [b"%PDF-1.4\n".as_slice(), &[b'a'; 9000], b"\0"].concat();
        for pdf in [
            b"%PDF-1.4\n1 0 obj\nendobj\nstartxref\n9\n%%EOF\n".as_slice(),
            b"%PDF-1.7\n\0 the rest is lost",
            &far,
        ] {
            assert_eq!(kind(pdf), Kind::Pdf, "{} bytes", pdf.len());
        }
    }
}
