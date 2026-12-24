//! What a file is by its content: a PDF and a picture are told apart from text whatever the
//! extension says. The first letters of most formats are printable, so a text may begin with them
//! too: something that no text has must follow.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// How much of the start of a file is looked at: other bytes may stand before the header of a PDF.
const HEAD: u64 = 1024;
/// Where a picture has its first NUL byte at the latest: a JPEG that begins with a description in
/// XML has it after the address of the format.
const PICTURE_HEAD: usize = 64;
/// The size of `%PDF-1.7`.
const HEADER: usize = 8;
/// How much of a file with the header of a PDF is looked at: its streams have NUL bytes, a text
/// has none.
const PDF_HEAD: u64 = 64 * 1024;
/// How much of the end of such a file is searched for the place of its table of objects.
const PDF_TAIL: u64 = 2048;

/// How `read_file` treats a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Anything else, also a file that cannot be read: the reading itself says why.
    Text,
    Pdf,
    /// It begins as a PDF and does not end as one: a part of a PDF, shown as a text when nothing
    /// better can be made of it.
    CutPdf,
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
    if is_picture(&head[..head.len().min(PICTURE_HEAD)]) {
        return Ok(Kind::Picture);
    }
    let Some(header) = pdf_header(&head) else {
        return Ok(Kind::Text);
    };
    file.rewind()?;
    let start = at_most(file, PDF_HEAD)?;
    // A whole PDF has a NUL byte or its objects and the place of their table, mostly all of them; a
    // part of one mostly the first. A program that writes PDF files has their header and their end
    // in its text.
    let first = matches!(header, Header::First);
    let is_pdf = start.contains(&0) || first && has_object(&start) && ends_like_pdf(file)?;
    Ok(if is_pdf {
        Kind::Pdf
    } else if first && begins_with_object(&start) {
        Kind::CutPdf
    } else {
        Kind::Text
    })
}

/// Whether only blanks and comments stand between the header `bytes` begin with ([`Header::First`])
/// and the first object, as in every PDF. A text about the format has words there, or after
/// `1 0 obj`, where an object has its value: a sign or a number.
fn begins_with_object(bytes: &[u8]) -> bool {
    let start = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let header = start.trim_ascii_start();
    let mut rest = header[header.len().min(HEADER)..].trim_ascii_start();
    while rest.starts_with(b"%") {
        let end = rest.iter().position(|b| b"\r\n".contains(b));
        rest = rest[end.unwrap_or(rest.len())..].trim_ascii_start();
    }
    let object = after_number(rest).and_then(after_number);
    let value = object.and_then(|rest| rest.strip_prefix(b"obj"));
    value.is_some_and(|value| {
        let first = value.trim_ascii_start().first();
        first.is_none_or(|b| b"<[(/%".contains(b) || b.is_ascii_digit())
    })
}

/// What stands after the number at the start of `bytes` and the blanks that must follow it.
fn after_number(bytes: &[u8]) -> Option<&[u8]> {
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    let rest = &bytes[digits..];
    let next = rest.trim_ascii_start();
    (digits > 0 && next.len() < rest.len()).then_some(next)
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

/// Where the header of a PDF stands.
enum Header {
    /// At the start, or after a byte order mark and blanks.
    First,
    Later,
}

/// Looks for `%PDF-1.7`.
fn pdf_header(head: &[u8]) -> Option<Header> {
    let is_header = |part: &[u8]| {
        matches!(part, [b'%', b'P', b'D', b'F', b'-', major, b'.', minor]
            if major.is_ascii_digit() && minor.is_ascii_digit())
    };
    let at = head.windows(HEADER).position(is_header)?;
    let before = &head[..at];
    let before = before.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(before);
    Some(if before.trim_ascii().is_empty() {
        Header::First
    } else {
        Header::Later
    })
}

/// Whether an object begins in `bytes`: `12 0 obj`, with any blanks and line breaks between.
fn has_object(bytes: &[u8]) -> bool {
    const KEY: &[u8] = b"obj";
    let numbered = |at: usize| before_number(&bytes[..at]).and_then(before_number);
    let mut parts = bytes.windows(KEY.len()).enumerate();
    parts.any(|(at, part)| part == KEY && numbered(at).is_some())
}

/// What stands before the number at the end of `bytes`; `None`: there is no number with blanks
/// after it.
fn before_number(bytes: &[u8]) -> Option<&[u8]> {
    let number = bytes.trim_ascii_end();
    let digits = number.iter().rev().take_while(|b| b.is_ascii_digit());
    let digits = digits.count();
    (digits > 0 && number.len() < bytes.len()).then(|| &number[..number.len() - digits])
}

/// Whether the file ends as a PDF does. Other bytes after the end are common, zeros among them.
fn ends_like_pdf(file: &mut (impl Read + Seek)) -> io::Result<bool> {
    const KEY: &[u8] = b"startxref";
    let size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(size.saturating_sub(PDF_TAIL)))?;
    let tail = at_most(file, PDF_TAIL)?;
    let mut parts = tail.windows(KEY.len()).enumerate();
    let named = parts.any(|(at, part)| {
        part == KEY && may_end(&tail[..at]) && names_table(&tail[at + KEY.len()..])
    });
    Ok(named || tail.contains(&0))
}

/// Whether the objects of a file may end with `before`, so that a `startxref` after it is no word
/// of a sentence: with a line, a dictionary or an object, and blanks.
fn may_end(before: &[u8]) -> bool {
    let blanks = before.iter().rev().take_while(|b| b" \t\x0C".contains(b));
    let before = &before[..before.len() - blanks.count()];
    let ends: [&[u8]; 4] = [b"\n", b"\r", b">>", b"endobj"];
    before.is_empty() || ends.iter().any(|end| before.ends_with(end))
}

/// Whether a `startxref` that `rest` follows says where the table of the objects is: a number, and
/// after it the mark of the end, a part of it or nothing.
fn names_table(rest: &[u8]) -> bool {
    const END: &[u8] = b"%%EOF";
    let rest = rest.trim_ascii_start();
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    let after = rest[digits..].trim_ascii_start();
    digits > 0 && (after.starts_with(END) || END.starts_with(after))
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
            b"\xFF\xD8\xFF\xE1\x12\x34http://ns.adobe.com/xap/1.0/\0<x:xmpmeta",
            b"GIF87a\x01\0\x01\0\x80\0\0",
            b"GIF89a\x20\x03\x58\x02\xF7\0\0",
            b"RIFF\x24\0\0\0WEBPVP8 ",
            bmp,
        ] {
            assert_eq!(kind(picture), Kind::Picture, "{picture:?}");
        }
    }

    /// Both sides of the border: files that must be read as PDF, and texts that begin like one.
    #[test]
    fn a_pdf_is_told_from_a_text() {
        let far = [[b' '; 1024].as_slice(), b"%PDF-1.4 \0"].concat();
        let texts = [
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
            b"print(\"%PDF-1.4\")\nprint(\"startxref\")\nprint(\"startxref 0\")",
            b"%PDF-1.7 is the header.\nThe writer emits startxref 123 here.",
            b"%PDF-1.7 is the header, 1 0 obj an object.\nIt emits startxref 123 %%EOF at the end.",
            b"%PDF-1.7 is the header, 1 0 obj an object.\nstartxref 123 is the place of the table",
            b"%PDF-1.7 is the header. Any obj may follow. The end:\nstartxref\n123\n%%EOF\n",
            b"%PDF-1.7 is the header, 1 0 obj an object. The end:\nstartxref\n(a number)\n%%EOF\n",
            b"%PDF-1.7 is the header, 1 0 obj an object. The end is startxref\n123\n%%EOF\n",
            b"%PDF-1.7 is the header, 1 and 0 obj are no object. The end:\nstartxref\n123\n%%EOF\n",
            // A header and an object, and words where a PDF has none.
            b"%PDF-1.7\n",
            b"%PDF-1.7\n% only a comment",
            b"%PDF-1.7 begins a file:\n1 0 obj\n<<",
            b"%PDF-1.7\nThen come objects:\n1 0 obj\n<<",
            b"%PDF-1.7\n1 0 obj begins an object",
            b"%PDF-1.7\n1 0 objects",
            b"%PDF-1.7\n1 0 obj \xD0\xBD\xD0\xB0\xD1\x87\xD0\xB0\xD0\xBB\xD0\xBE",
            &far,
        ];
        let far = [b"%PDF-1.4\n".as_slice(), &[b'a'; 9000], b"\0"].concat();
        let whole = b"%PDF-1.4\n1 0 obj\nendobj\nstartxref\n9\n%%EOF\n".as_slice();
        let zeros = [whole, &[b'\n'; 70_000], &[0; 4096]].concat();
        // The first part of a linearised file ends with a table of its own, the place of which is 0.
        let linearised = [
            b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n12 0 obj\n<</Linearized 1/L 90000>>\nendobj\n"
                .as_slice(),
            b"startxref\r\n0\r\n%%EOF\r\n",
            &[b' '; 80_000],
            b"\r\n1 0 obj\r\nendobj\r\nstartxref\r\n116\r\n%%EOF\r\n",
        ]
        .concat();
        let pdfs = [
            zeros.as_slice(),
            &linearised,
            // Other blanks between the words of an object, and before the place of the table.
            b"%PDF-1.4\n1  0 obj\nendobj\nstartxref\n9\n%%EOF\n",
            b"%PDF-1.4\n1 0  obj\nendobj\nstartxref\n9\n%%EOF\n",
            b"%PDF-1.4\n1\t0\tobj\nendobj\nstartxref\n9\n%%EOF\n",
            b"%PDF-1.4\r\n1\r\n0\r\nobj<<>>endobj\r\nstartxref\r\n9\r\n%%EOF\r\n",
            b"%PDF-1.4\n1 0\x0C \nobj\nendobj\n \t startxref\n9\n%%EOF\n",
            b"%PDF-1.4\n1 0 obj\nendobj\ntrailer<</Size 2/Root 1 0 R>>startxref\n9\n%%EOF",
            b"%PDF-1.4\n1 0 obj\nendobj\ntrailer<</Size 2/Root 1 0 R>> startxref 9 %%EOF",
            b"%PDF-1.4\n1 0 obj\nendobj startxref\n9\n%%EOF",
            // The last bytes are lost.
            b"%PDF-1.4\n1 0 obj\nendobj\nstartxref\n9\n%%EO",
            // Other bytes after the end, or no mark of the end.
            b"%PDF-1.4\r1 0 obj\rendobj\rstartxref\r9\r%%EOF\r<!-- sent by a server -->\r",
            b"%PDF-1.4\n1 0 obj\nendobj\nstartxref\n9\n%%EOF\nthe word startxref after the end",
            b"%PDF-1.4\n1 0 obj\nendobj\nstartxref\n9\n",
            // The end of an old version, then that of the new one.
            b"%PDF-1.4\n1 0 obj\nendobj\nstartxref\n9\n%%EOF\n1 0 obj\nendobj\nstartxref\n50\n%%EOF",
            b"%PDF-1.4\n1 0 obj\nendobj\nstartxref\n9\n%%EOF\n".as_slice(),
            b"%PDF-1.7\n\0 the rest is lost",
            b"\xEF\xBB\xBF\r\n%PDF-1.4\n1 0 obj\nendobj\nstartxref\n9\n%%EOF\n",
            b"X-Header: from a printer\n%PDF-1.7\n\0 the rest",
            &far,
        ];
        let cut = [
            b"%PDF-1.4\n1 0 obj\n<< /Type /Cat".as_slice(),
            b"%PDF-1.4\n1 0 obj",
            b"\xEF\xBB\xBF\n%PDF-1.4 \r\n%\xE2\xE3\xCF\xD3\r\n% made by a program\r\n12 0 obj<<",
            b"%PDF-1.4 %\xE2\xE3\xCF\xD3\r1\t0  obj\r[1 2]",
            b"%PDF-1.4\n1 0 obj\n42\nendobj\nxref\n0 2\ntrailer\n<<>>\nstartx",
        ];
        for (expected, files) in [
            (Kind::Text, texts.as_slice()),
            (Kind::Pdf, &pdfs),
            (Kind::CutPdf, &cut),
        ] {
            for file in files {
                let start = String::from_utf8_lossy(&file[..file.len().min(120)]);
                assert_eq!(kind(file), expected, "{start:?}");
            }
        }
    }
}
