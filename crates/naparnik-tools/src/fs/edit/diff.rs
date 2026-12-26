//! A bounded unified diff for the permission question and the tool result.

use std::borrow::Cow;

use naparnik_core::display::diff::{self, Row, hidden};
use similar::TextDiff;

use crate::fs::{MAX_DIFF_LINES, MAX_LINE_CHARS, first_chars};
use crate::model_text;

const CONTEXT: usize = 100;

pub(super) fn new_file_diff(name: &str, content: &str, bom: bool) -> String {
    if content.is_empty() {
        let empty = model_text::NEW_EMPTY;
        return if bom {
            format!("{empty}\n{}", model_text::ADD_BOM)
        } else {
            empty.to_owned()
        };
    }
    write_diff(name, "", content, bom)
}

pub(super) fn write_diff(name: &str, old: &str, new: &str, added_bom: bool) -> String {
    if !added_bom {
        return unified_diff(name, old, new);
    }
    if old == new {
        return model_text::ADD_BOM.to_owned();
    }
    format!("{}\n{}", model_text::ADD_BOM, unified_diff(name, old, new))
}

pub(super) fn unified_diff(name: &str, old: &str, new: &str) -> String {
    let full = line_diff(name, old, new);
    if full.is_empty() {
        return model_text::NO_CHANGES.to_owned();
    }
    let mut lines = full.split_terminator('\n');
    let shown: Vec<_> = lines.by_ref().take(MAX_DIFF_LINES).collect();
    let rows = diff::rows(&shown);
    let mut out = Vec::new();
    let long: Vec<_> = rows
        .iter()
        .map(|row| row.body.chars().nth(MAX_LINE_CHARS).is_some())
        .collect();
    let (bodies, mut ends): (Vec<_>, Vec<_>) = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            if long[i] || row.peer.is_some_and(|j| long[j]) {
                let (body, end) = push_line(&mut out, row, row.peer.map(|j| &rows[j]));
                (body, Some(end))
            } else {
                out.push(row.line.to_owned());
                (row.body, Some(row.body.len()))
            }
        })
        .unzip();
    for (end, ambiguous) in ends.iter_mut().zip(diff::ambiguous(&rows, &bodies)) {
        if ambiguous {
            *end = None;
        }
    }
    let (extra, missing, invisible) = overflow(lines, &rows, &mut ends);
    let partial = diff::omitted(&rows, &ends);
    if invisible {
        out.push(diff::HIDDEN_IN_CUT.to_owned());
    }
    if missing + partial.len() > 0 {
        out.push(diff::notice(missing + partial.len(), &partial));
    }
    if extra > 0 {
        out.push(model_text::diff_cut(extra));
    }
    out.join("\n")
}

/// Count each replacement block beyond the limit by its longer side. In the
/// first block some deletions may already be on screen without the additions.
fn overflow<'a>(
    lines: impl Iterator<Item = &'a str>,
    rows: &[Row<'_>],
    ends: &mut [Option<usize>],
) -> (usize, usize, bool) {
    let mut remaining = rows
        .iter()
        .enumerate()
        .rev()
        .take_while(|(_, row)| !row.sign().is_empty() || row.line.starts_with('\\'))
        .filter(|(_, row)| row.sign() == "-" && row.peer.is_none());
    let (mut extra, mut missing, mut invisible) = (0, 0, false);
    let (mut removed, mut added) = (0usize, 0usize);
    let mut first = true;
    for line in lines {
        extra += 1;
        invisible |= hidden(line, line.starts_with(['-', '+']));
        match line.as_bytes().first() {
            Some(b'-') => removed += 1,
            Some(b'+') => {
                if first
                    && added >= removed
                    && let Some((i, _)) = remaining.next()
                {
                    ends[i] = None;
                } else {
                    added += 1;
                }
            }
            Some(b'\\') if extra == 1 && missing_newline(rows) => ends[rows.len() - 1] = None,
            Some(b'\\') => {}
            _ => {
                missing += removed.max(added);
                (removed, added) = (0, 0);
                first = false;
            }
        }
    }
    (extra, missing + removed.max(added), invisible)
}

/// The first omitted row is a newline marker. It matters only for a changed
/// line whose counterpart did not have the same marker.
fn missing_newline(rows: &[Row<'_>]) -> bool {
    let Some(last) = rows.last() else {
        return false;
    };
    let other_marker = last.peer.and_then(|i| rows.get(i + 1));
    !last.sign().is_empty() && other_marker.is_none_or(|row| !row.line.starts_with('\\'))
}

/// Only LF separates lines in file tools. Protect a lone CR from the line tokenizer
/// and its end-of-file detection. Escape the escape byte as well (UTF-16 can contain NUL).
fn lf_text(text: &str) -> Cow<'_, str> {
    if text.contains(['\r', '\0']) {
        return Cow::Owned(text.replace('\0', "\0n").replace('\r', "\0r"));
    }
    Cow::Borrowed(text)
}

fn line_diff(name: &str, old: &str, new: &str) -> String {
    let (old, new) = (lf_text(old), lf_text(new));
    let name = name.replace('\n', "\\n").replace('\r', "\\r");
    let full = TextDiff::from_lines(old.as_ref(), new.as_ref())
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{name}"), &format!("b/{name}"))
        .to_string();
    if full.contains('\0') {
        return full.replace("\0r", "\r").replace("\0n", "\0");
    }
    full
}

/// Keep the sign and a window around the first difference. Side notes stand on their
/// own lines so an editor can show the excerpt without treating a marker as file text.
fn push_line<'a>(out: &mut Vec<String>, row: &Row<'a>, peer: Option<&Row<'_>>) -> (&'a str, usize) {
    let (sign, body) = (row.sign(), row.body);
    let total = body.chars().count();
    let prefix = &body[..row.prefix];
    let start = prefix
        .char_indices()
        .rev()
        .nth(CONTEXT - 1)
        .map_or(0, |(i, _)| i);
    let left = &body[..start];
    // Keep the same number of characters of the common tail on both sides.
    let mut limit = MAX_LINE_CHARS;
    if let Some(other) = peer {
        let used = body[start..row.end].chars().count();
        let theirs = other.body[start..other.end].chars().count();
        if theirs <= limit && used < theirs {
            limit -= theirs - used;
        }
    }
    let shown = first_chars(&body[start..], limit);
    let right = &body[start + shown.len()..];
    if !left.is_empty() {
        out.push(model_text::diff_line_cut(
            left.chars().count(),
            total,
            true,
            hidden(left, row.changed()),
        ));
    }
    out.push(format!("{sign}{shown}"));
    if !right.is_empty() {
        out.push(model_text::diff_line_cut(
            right.chars().count(),
            total,
            false,
            hidden(right, row.changed()),
        ));
    }
    (shown, start + shown.len())
}
