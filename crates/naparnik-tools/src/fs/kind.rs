//! What a file is by its first bytes: a PDF and a picture are told apart from text by their
//! content, whatever the extension says.

use std::fs;
use std::io::Read as _;
use std::path::Path;

/// How much of the start of a file is looked at.
const HEAD: u64 = 32;

/// How `read_file` treats a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Anything else, also a file that cannot be read: the reading itself says why.
    Text,
    Pdf,
    /// PNG, JPEG, GIF, WebP or BMP.
    Picture,
}

/// The kind of the file `abs`. Only a regular file is opened: opening a FIFO would block.
pub(super) fn of(abs: &Path) -> Kind {
    if !fs::metadata(abs).is_ok_and(|meta| meta.is_file()) {
        return Kind::Text;
    }
    let mut head = Vec::new();
    match fs::File::open(abs).and_then(|file| file.take(HEAD).read_to_end(&mut head)) {
        Ok(_) => from_head(&head),
        Err(_) => Kind::Text,
    }
}

fn from_head(head: &[u8]) -> Kind {
    if head.starts_with(b"%PDF-") {
        Kind::Pdf
    } else if is_picture(head) {
        Kind::Picture
    } else {
        Kind::Text
    }
}

fn is_picture(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"\xFF\xD8\xFF")
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP".as_slice()))
        || is_bmp(head)
}

/// "BM" may begin a text too, so the header is checked: two reserved fields of zeros, then the
/// size of the next header, one of the few there are.
fn is_bmp(head: &[u8]) -> bool {
    head.starts_with(b"BM")
        && head.get(6..10) == Some([0; 4].as_slice())
        && matches!(
            head.get(14..18),
            Some([12 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0])
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_bytes_tell_the_kind() {
        let bmp = b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x02\0\0\0";
        for picture in [
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(),
            b"\xFF\xD8\xFF\xE0\0\x10JFIF",
            b"GIF87a\x01\0",
            b"GIF89a\x01\0",
            b"RIFF\x24\0\0\0WEBPVP8 ",
            bmp,
        ] {
            assert_eq!(from_head(picture), Kind::Picture, "{picture:?}");
        }
        assert_eq!(from_head(b"%PDF-1.7\n"), Kind::Pdf);
        for text in [
            b"".as_slice(),
            b"BM",
            b"BMW and other cars are listed here",
            b"RIFF\x24\0\0\0WAVEfmt ",
            b"text about %PDF-1.7",
        ] {
            assert_eq!(from_head(text), Kind::Text, "{text:?}");
        }
    }
}
