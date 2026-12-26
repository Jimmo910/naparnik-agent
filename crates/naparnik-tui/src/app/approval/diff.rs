//! A bounded approval preview. Allocate space for the warning before optional context.
//! A warning that needs more than the available rows keeps the dialog unanswerable.

use std::borrow::Cow;
use std::ops::Range;

use naparnik_core::display::{diff, sanitize};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use crate::app::MAX_DIFF_LINES;
use crate::app::lines::{truncate, wrap};
use crate::app::tools::{diff_lines_within, diff_style};
use crate::theme::Theme;

pub(super) fn preview(
    input: &str,
    file_edit: bool,
    theme: Theme,
    room: usize,
    width: u16,
) -> Vec<Line<'static>> {
    if !file_edit {
        return diff_lines_within(input, theme, room)
            .into_iter()
            .map(|line| truncate(line, width))
            .collect();
    }
    let (lines, notes) = layout(input, width, room);
    lines
        .into_iter()
        .map(|line| {
            let style = diff_style(&line, theme);
            Line::from(Span::styled(line, style))
        })
        .chain(
            notes
                .into_iter()
                .map(|s| Line::from(Span::styled(s, theme.warning()))),
        )
        .collect()
}

/// A single-file edit in the line dialog, with the same limits and warnings as the TUI.
pub fn approval_diff(input: &str, width: u16, room: usize) -> Vec<String> {
    let (mut lines, notes) = layout(input, width, room);
    lines.extend(notes);
    lines
}

fn layout(input: &str, width: u16, room: usize) -> (Vec<String>, Vec<String>) {
    let mut omitted = 0;
    let mut hidden = false;
    let mut partial = Vec::new();
    let mut lines = Vec::new();
    for line in input.split_terminator('\n') {
        if let Some(n) = diff::notice_count(line) {
            omitted = n;
            let offset = usize::from(lines.first() == Some(&"[+ UTF-8 BOM]"));
            partial.extend(diff::partial_rows(line).map(|i| i + offset));
        } else if line.starts_with(diff::HIDDEN_IN_CUT) {
            hidden = true;
        } else if !line.starts_with("… [line cut,") {
            lines.push(line);
        }
    }
    let rows = diff::rows(&lines);
    let pieces = excerpts(&rows, usize::from(width));
    let order = priority(&rows);
    let bodies: Vec<_> = pieces
        .iter()
        .map(|p| p.text.get(1..).unwrap_or_default())
        .collect();
    let ambiguous = diff::ambiguous(&rows, &bodies);
    let mut limit = room.min(MAX_DIFF_LINES).min(rows.len());
    loop {
        let mut visible = vec![false; rows.len()];
        let mut ends = vec![None; rows.len()];
        for &i in &order[..limit] {
            visible[i] = true;
            if !ambiguous[i] {
                ends[i] = Some(pieces[i].end);
            }
        }
        let more = diff::omitted(&rows, &ends)
            .iter()
            .filter(|i| !partial.contains(i))
            .count();
        let invisible = hidden
            || pieces.iter().enumerate().any(|(i, piece)| {
                piece.hidden || (ends[i].is_none() && diff::hidden(rows[i].line, rows[i].changed()))
            });
        let notes = warnings(omitted.saturating_add(more), invisible, width);
        let slots = room.saturating_sub(notes.len());
        if limit <= slots {
            let shown = pieces
                .into_iter()
                .zip(visible)
                .filter_map(|(piece, show)| show.then_some(piece.text))
                .collect();
            return (shown, notes);
        }
        limit = slots;
    }
}

/// Select by importance, then render in file order. Keep a pair together even if
/// there are several deletions before the first insertion.
fn priority(rows: &[diff::Row<'_>]) -> Vec<usize> {
    let mut order: Vec<_> = (0..rows.len()).collect();
    order.sort_by_key(|&i| {
        let row = &rows[i];
        let rank = if row.peer.is_some() {
            0
        } else if row.changed() || row.line.starts_with("\\ No newline") {
            1
        } else if row.line.starts_with("@@ ") {
            2
        } else {
            3
        };
        (rank, row.peer.map_or(i, |j| i.min(j)))
    });
    order
}

fn warnings(count: usize, hidden: bool, width: u16) -> Vec<String> {
    let more = (count > 0).then(|| diff::warning(count));
    let invisible = hidden.then(|| diff::HIDDEN.to_owned());
    more.into_iter()
        .chain(invisible)
        .flat_map(|s| wrap(Line::from(s), width))
        .map(|line| line.to_string())
        .collect()
}

struct Piece {
    text: String,
    /// Byte offset in the original body, before escaping.
    end: usize,
    hidden: bool,
}

fn excerpts(rows: &[diff::Row<'_>], width: usize) -> Vec<Piece> {
    let windows: Vec<_> = rows.iter().map(|row| fit(row, width)).collect();
    rows.iter()
        .enumerate()
        .map(|(i, row)| {
            let Range { start, mut end } = windows[i];
            // Keep equal tails equal even when the replacement is wider than the original.
            if let Some(j) = row.peer
                && let Some(tail) = windows[j].end.checked_sub(rows[j].end)
            {
                end = end.min(row.end + tail);
            }
            let mut text = row.sign().to_owned();
            if start > 0 {
                text.push('…');
            }
            let mut shown = visible_text(&row.body[start..end]);
            if end == row.body.len() && !row.sign().is_empty() {
                let tail = shown.trim_end_matches(' ').len();
                if tail < shown.len() {
                    let marks = "␣".repeat(shown.len() - tail);
                    shown.to_mut().replace_range(tail.., &marks);
                }
            }
            text.push_str(&shown);
            if end < row.body.len() && text.width() < width {
                text.push('…');
            }
            Piece {
                text,
                end,
                hidden: diff::hidden(&row.body[..start], row.changed())
                    || diff::hidden(&row.body[end..], row.changed()),
            }
        })
        .collect()
}

fn visible_text(s: &str) -> Cow<'_, str> {
    let clean = sanitize(s);
    if !clean.contains('\t') && !clean.contains(diff::special_space) {
        return clean;
    }
    let mut out = String::new();
    for c in clean.chars() {
        if c == '\t' {
            out.push('⇥');
        } else if diff::special_space(c) {
            out.push_str(&format!("\\x{:02x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

fn fit(row: &diff::Row<'_>, width: usize) -> Range<usize> {
    let body = row.body;
    if visible_text(row.line).width() <= width {
        return 0..body.len();
    }
    let start = window_start(body, row.prefix, width / 3);
    let mut room = width.saturating_sub(row.sign().len() + usize::from(start > 0));
    let mut end = start;
    for g in body[start..].graphemes(true) {
        let cols = visible_text(g).width();
        let more = end + g.len() < body.len();
        if cols + usize::from(more) > room {
            break;
        }
        room -= cols;
        end += g.len();
    }
    start..end
}

/// Leave up to a third of the width for context before the first different grapheme.
fn window_start(body: &str, common: usize, mut room: usize) -> usize {
    if common == 0 {
        return 0;
    }
    let mut start = body.len();
    for (at, g) in body.grapheme_indices(true).rev() {
        if at + g.len() <= common {
            let Some(left) = room.checked_sub(visible_text(g).width().max(1)) else {
                break;
            };
            room = left;
        }
        start = at;
    }
    start
}
