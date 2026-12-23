//! Byte projection for CommonMark code span normalization.

use std::ops::Range;

use super::{Mark, intersect};

/// Locate the first selected character retained after removing the delimiters, collapsing
/// line endings into one space and trimming the optional pair of outer spaces.
pub(super) fn mark(code: &str, raw: &str, target: &Range<usize>) -> Option<Mark> {
    let (base, body) = body(raw)?;
    let units = units(body);
    let used = content_units(&units);
    if !used.iter().map(|unit| unit.value).eq(code.chars()) {
        return None;
    }
    let mut offset = 0;
    for unit in used {
        let end = offset + unit.value.len_utf8();
        if intersect(&(base + unit.start..base + unit.end), target).is_some() {
            return Some((offset..end, base + unit.start));
        }
        offset = end;
    }
    None
}

fn body(raw: &str) -> Option<(usize, &str)> {
    let ticks = raw.bytes().take_while(|byte| *byte == b'`').count();
    let stop = raw.len().checked_sub(ticks)?;
    let tail = raw.get(stop..)?;
    if !tail.bytes().all(|byte| byte == b'`') {
        return None;
    }
    Some((ticks, raw.get(ticks..stop)?))
}

struct Unit {
    value: char,
    start: usize,
    end: usize,
}

fn units(body: &str) -> Vec<Unit> {
    let mut chars = body.char_indices().peekable();
    let mut out = Vec::new();
    while let Some((start, value)) = chars.next() {
        let mut end = start + value.len_utf8();
        if value == '\r' && chars.peek().is_some_and(|(_, value)| *value == '\n') {
            chars.next();
            end += 1;
        }
        let value = if matches!(value, '\r' | '\n') {
            ' '
        } else {
            value
        };
        out.push(Unit { value, start, end });
    }
    out
}

fn content_units(units: &[Unit]) -> &[Unit] {
    if let [first, middle @ .., last] = units
        && first.value == ' '
        && last.value == ' '
        && middle.iter().any(|unit| unit.value != ' ')
    {
        return middle;
    }
    units
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_the_second_literal_after_crlf_and_spaces() {
        let raw = "`` 界 needle\r\nneedle ``";
        let start = raw.rfind("needle").unwrap();
        let offset = "界 needle ".len();
        assert_eq!(
            mark("界 needle needle", raw, &(start..start + "needle".len())),
            Some((offset..offset + 1, start))
        );
    }

    #[test]
    fn preserves_wholly_blank_code_spans() {
        assert_eq!(mark("   ", "`   `", &(2..3)), Some((1..2, 2)));
        assert_eq!(mark("   ", "`   `", &(0..1)), None);
    }
}
