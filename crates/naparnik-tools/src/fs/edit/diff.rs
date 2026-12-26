//! A bounded unified diff for the permission question and the tool result.

use naparnik_core::display::{diff_prefixes, hides};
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
    let diff = TextDiff::from_lines(old, new);
    let full = diff
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{name}"), &format!("b/{name}"))
        .to_string();
    if full.is_empty() {
        return model_text::NO_CHANGES.to_owned();
    }
    let mut lines = full.lines();
    let shown: Vec<_> = lines.by_ref().take(MAX_DIFF_LINES).collect();
    let prefixes = diff_prefixes(&shown, |s| s.chars().nth(MAX_LINE_CHARS).is_some());
    let mut out = Vec::new();
    for (line, common) in shown.into_iter().zip(prefixes) {
        push_line(&mut out, line, common);
    }
    let extra = lines.count();
    if extra > 0 {
        out.push(model_text::diff_cut(extra));
    }
    out.join("\n")
}

/// Keep the sign and a window around the first difference. Side notes stand on their
/// own lines so an editor can show the excerpt without treating a marker as file text.
fn push_line(out: &mut Vec<String>, line: &str, common: usize) {
    let Some((sign, body)) = line.split_at_checked(1) else {
        out.push(line.to_owned());
        return;
    };
    let total = body.chars().count();
    if common == 0 && total <= MAX_LINE_CHARS {
        out.push(line.to_owned());
        return;
    }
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
}
