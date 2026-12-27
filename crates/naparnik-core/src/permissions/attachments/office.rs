//! Inspect the ZIP directory without extracting entries or trusting sizes of uncompressed data.
//! Word and Excel packages share a signature. Check for a single, matching main part.

use super::Format;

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
        match name {
            b"[Content_Types].xml" => types = true,
            b"word/document.xml" if main.is_none() => main = Some(Format::Docx),
            b"xl/workbook.xml" if main.is_none() => main = Some(Format::Xlsx),
            b"word/document.xml" | b"xl/workbook.xml" => return None,
            _ if name.ends_with(b"/vbaProject.bin") => return None,
            _ => {}
        }
    }
    if types && directory.is_empty() {
        main
    } else {
        None
    }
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
        || local.get(30..30 + length)? != name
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
