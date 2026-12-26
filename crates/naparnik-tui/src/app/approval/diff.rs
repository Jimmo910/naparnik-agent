//! Narrow approval dialogs must keep the change in view even within an excerpt.

use naparnik_core::display::diff_prefixes;
use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use crate::app::lines::truncate;
use crate::app::tools::diff_lines_within;
use crate::theme::Theme;

pub(super) fn preview(diff: &str, theme: Theme, room: usize, width: u16) -> Vec<Line<'static>> {
    let lines = diff_lines_within(diff, theme, room);
    let text: Vec<_> = lines
        .iter()
        .map(|line| line.spans.first().map_or("", |span| span.content.as_ref()))
        .collect();
    // The sign takes one column.
    let prefixes = diff_prefixes(&text, |s| s.width() >= usize::from(width));
    lines
        .into_iter()
        .zip(prefixes)
        .map(|(mut line, common)| {
            if common > 0 {
                // Only signed lines with a matching counterpart have a nonzero prefix.
                let span = &mut line.spans[0];
                let (sign, body) = span.content.split_at(1);
                let start = window_start(body, common, usize::from(width) / 3);
                if start > 0 {
                    span.content = format!("{sign}…{}", &body[start..]).into();
                }
            }
            truncate(line, width)
        })
        .collect()
}

/// Leave up to a third of the width for context before the first different grapheme.
fn window_start(body: &str, common: usize, mut room: usize) -> usize {
    let mut start = body.len();
    for (at, g) in body.grapheme_indices(true).rev() {
        if at + g.len() <= common {
            let Some(left) = room.checked_sub(g.width()) else {
                break;
            };
            room = left;
        }
        start = at;
    }
    start
}
