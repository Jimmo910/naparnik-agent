//! Inspect the ZIP directory without extracting entries or trusting sizes of uncompressed data.
//! Word and Excel packages share a signature. Check for a single, matching main part.

use super::Format;

pub(super) fn has_directory(bytes: &[u8]) -> bool {
    directory(bytes).is_some()
}

pub(super) fn kind(bytes: &[u8]) -> Option<Format> {
    if !bytes.starts_with(b"PK\x03\x04") {
        return None;
    }
    let (data, mut directory, count) = directory(bytes)?;
    let mut types = false;
    let mut main = None;
    for _ in 0..count {
        let (name, rest) = entry(directory, data)?;
        directory = rest;
        let part = name.to_ascii_lowercase();
        if part.as_slice() == b"[content_types].xml" {
            types = true;
        } else if part.as_slice() == b"vbaproject.bin" || part.ends_with(b"/vbaproject.bin") {
            return None;
        }
        if let Some(format) = main_part(&part)
            && main.replace(format).is_some()
        {
            return None;
        }
    }
    if types && directory.is_empty() {
        main
    } else {
        None
    }
}

// Some editors number the main part, including the first one in a package.
fn main_part(name: &[u8]) -> Option<Format> {
    let stem = name.strip_suffix(b".xml")?;
    let (format, number) = match stem.strip_prefix(b"word/document") {
        Some(number) => (Format::Docx, number),
        None => (Format::Xlsx, stem.strip_prefix(b"xl/workbook")?),
    };
    number.iter().all(u8::is_ascii_digit).then_some(format)
}

// Ordinary single-disk ZIP. The last record is 22 bytes followed by at most 65535 comment bytes.
fn directory(bytes: &[u8]) -> Option<(&[u8], &[u8], usize)> {
    let from = bytes.len().saturating_sub(22 + u16::MAX as usize);
    let offset = bytes[from..].windows(4).rposition(|p| p == b"PK\x05\x06")?;
    let (body, end) = bytes.split_at(from + offset);
    let count = short(end, 10)?;
    if short(end, 4)? != 0
        || short(end, 6)? != 0
        || short(end, 8)? != count
        || end.len() != 22 + short(end, 20)?
    {
        return None;
    }
    let (data, index) = body.split_at_checked(long(end, 16)?)?;
    (index.len() == long(end, 12)?).then_some((data, index, count))
}

fn entry<'a>(index: &'a [u8], data: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
    if !index.starts_with(b"PK\x01\x02") || short(index, 8)? & 1 != 0 {
        return None;
    }
    let length = short(index, 28)?;
    let name = index.get(46..46 + length)?;
    let next = 46 + length + short(index, 30)? + short(index, 32)?;
    let local = data.get(long(index, 42)?..)?;
    if !local.starts_with(b"PK\x03\x04")
        || short(local, 26)? != length
        || !local.get(30..30 + length)?.eq_ignore_ascii_case(name)
    {
        return None;
    }
    let start = 30 + length + short(local, 28)?;
    local.get(start..)?.get(..long(index, 20)?)?;
    Some((name, index.get(next..)?))
}

fn short(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn long(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize)
}
