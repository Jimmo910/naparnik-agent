//! A bounded unified diff for the permission question and the tool result.

use std::borrow::Cow;

use naparnik_core::display::{diff, hides};
use similar::TextDiff;

use crate::fs::{MAX_DIFF_LINES, MAX_LINE_CHARS, first_chars};
use crate::model_text;

const CONTEXT: usize = 100;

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
                let (body, end) = push_line(&mut out, row.line, row.prefix);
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
    let mut omitted = diff::omitted(&rows, &ends);
    let mut extra = 0;
    let mut hidden = false;
    for line in lines {
        extra += 1;
        omitted += usize::from(line.starts_with(['-', '+', '\\']));
        hidden |= hides(line);
    }
    if hidden {
        out.push(diff::HIDDEN_IN_CUT.to_owned());
    }
    if omitted > 0 {
        out.push(diff::notice(omitted));
    }
    if extra > 0 {
        out.push(model_text::diff_cut(extra));
    }
    out.join("\n")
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
fn push_line<'a>(out: &mut Vec<String>, line: &'a str, common: usize) -> (&'a str, usize) {
    let Some((sign, body)) = line.split_at_checked(1) else {
        out.push(line.to_owned());
        return (line, line.len());
    };
    let total = body.chars().count();
    let prefix = &body[..common];
    let start = prefix
        .char_indices()
        .rev()
        .nth(CONTEXT - 1)
        .map_or(0, |(i, _)| i);
    let left = &body[..start];
    let shown = first_chars(&body[start..], MAX_LINE_CHARS);
    let right = &body[start + shown.len()..];
    if !left.is_empty() {
        out.push(model_text::diff_line_cut(
            left.chars().count(),
            total,
            true,
            hides(left),
        ));
    }
    out.push(format!("{sign}{shown}"));
    if !right.is_empty() {
        out.push(model_text::diff_line_cut(
            right.chars().count(),
            total,
            false,
            hides(right),
        ));
    }
    (shown, start + shown.len())
}
