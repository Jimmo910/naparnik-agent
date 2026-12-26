//! A bounded approval preview. Allocate space for the warning before optional context.
//! A warning that needs more than the available rows keeps the dialog unanswerable.

use naparnik_core::display::{diff, hides, sanitize};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use crate::app::MAX_DIFF_LINES;
use crate::app::lines::{truncate, wrap};
use crate::app::tools::{diff_lines_within, diff_style};
use crate::theme::Theme;

pub(super) fn preview(diff: &str, theme: Theme, room: usize, width: u16) -> Vec<Line<'static>> {
    if !diff
        .lines()
        .any(|line| line.starts_with("@@ ") || line == "[+ UTF-8 BOM]")
    {
        return diff_lines_within(diff, theme, room)
            .into_iter()
            .map(|line| truncate(line, width))
            .collect();
    }
    approval_diff(diff, width, room)
        .into_iter()
        .map(|line| {
            let style = diff_style(&line, theme);
            Line::from(Span::styled(line, style))
        })
        .collect()
}

/// The rows of an edit preview for a terminal of the given width and available height.
/// The line dialog passes an unrestricted width.
pub fn approval_diff(input: &str, width: u16, room: usize) -> Vec<String> {
    let lines: Vec<_> = input.split_terminator('\n').collect();
    let omitted = lines
        .iter()
        .find_map(|line| diff::notice_count(line))
        .unwrap_or_default();
    let hidden = lines
        .iter()
        .any(|line| line.starts_with(diff::HIDDEN_IN_CUT));
    let lines: Vec<_> = lines
        .into_iter()
        .filter(|line| {
            diff::notice_count(line).is_none()
                && !line.starts_with(diff::HIDDEN_IN_CUT)
                && !line.starts_with("… [line cut,")
        })
        .collect();
    let rows = diff::rows(&lines);
    let pieces: Vec<_> = rows
        .iter()
        .map(|row| fit(row, usize::from(width)))
        .collect();
    let order = priority(&rows);
    // Escaped controls or the ellipsis itself can coincide with literal text.
    let bodies: Vec<_> = pieces
        .iter()
        .map(|p| p.text.get(1..).unwrap_or_default())
        .collect();
    let ambiguous = diff::ambiguous(&rows, &bodies);
    let mut limit = room.min(MAX_DIFF_LINES).min(rows.len());
    loop {
        let mut ends = vec![None; rows.len()];
        for &i in &order[..limit] {
            if !ambiguous[i] {
                ends[i] = Some(pieces[i].end);
            }
        }
        let count = omitted.saturating_add(diff::omitted(&rows, &ends));
        let invisible = hidden
            || pieces
                .iter()
                .enumerate()
                .any(|(i, piece)| piece.hidden || (ends[i].is_none() && hides(rows[i].line)));
        let notes = warnings(count, invisible, width);
        let slots = room.saturating_sub(notes.len());
        if limit <= slots {
            let visible = pieces
                .into_iter()
                .zip(ends)
                .filter_map(|(piece, end)| end.map(|_| piece.text));
            return visible.chain(notes).collect();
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
        } else if row.changed() {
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

fn fit(row: &diff::Row<'_>, width: usize) -> Piece {
    let mut clean = sanitize(row.line).into_owned();
    if clean.contains('\t') {
        clean = clean.replace('\t', "⇥");
    }
    let tail = clean.trim_end_matches(' ').len();
    if tail < clean.len() && !row.sign().is_empty() {
        clean.replace_range(tail.., &"␣".repeat(clean.len() - tail));
    }
    let body = row.body;
    if clean.width() <= width {
        return Piece {
            text: clean,
            end: body.len(),
            hidden: false,
        };
    }
    let start = window_start(body, row.prefix, width / 3);
    let mut text = row.sign().to_owned();
    if start > 0 {
        text.push('…');
    }
    let mut end = start;
    let mut room = width.saturating_sub(text.width());
    let tail = body.trim_end_matches(' ').len();
    for g in body[start..].graphemes(true) {
        let shown = match g {
            "\t" => "⇥".into(),
            " " if end >= tail => "␣".into(),
            _ => sanitize(g),
        };
        let more = end + g.len() < body.len();
        if shown.width() + usize::from(more) > room {
            if room > 0 {
                text.push('…');
            }
            break;
        }
        room -= shown.width();
        end += g.len();
        text.push_str(&shown);
    }
    Piece {
        text,
        end,
        hidden: hides(&body[..start]) || hides(&body[end..]),
    }
}

/// Leave up to a third of the width for context before the first different grapheme.
fn window_start(body: &str, common: usize, mut room: usize) -> usize {
    if common == 0 {
        return 0;
    }
    let mut start = body.len();
    for (at, g) in body.grapheme_indices(true).rev() {
        if at + g.len() <= common {
            let Some(left) = room.checked_sub(sanitize(g).width().max(1)) else {
                break;
            };
            room = left;
        }
        start = at;
    }
    start
}
