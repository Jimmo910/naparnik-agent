//! Which rows of the layout only continue the row above, for copying: the text without the breaks
//! the width made.

use std::collections::BTreeMap;

use naparnik_core::display::sanitize;
use pulldown_cmark::Parser;

use super::{Writer, parser_options};
use crate::markdown::wrap::{self, Piece};

/// How a row continues the row above.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Join {
    /// The spaces of the text that the break took out.
    pub(crate) gap: String,
    /// Columns at the start of the row that are not text: quote bars, the indent of a list item.
    pub(crate) indent: usize,
}

/// The rows of `render_markdown(text, width, _)` that continue the row above, by index.
pub(crate) fn joins(text: &str, width: u16) -> BTreeMap<usize, Join> {
    let clean = sanitize(text);
    let mut writer = Writer::new(usize::from(width).max(1), false);
    writer.joins = Some(BTreeMap::new());
    for event in Parser::new_ext(&clean, parser_options()) {
        writer.event(event);
    }
    writer.flush_line();
    writer.joins.unwrap_or_default()
}

fn text_of(pieces: &[Piece]) -> String {
    pieces.iter().map(|piece| piece.text.as_str()).collect()
}

impl Writer {
    /// Notes the breaks of `logical`, wrapped to `rows`; the first of them becomes row `at`.
    pub(super) fn note_joins(&mut self, at: usize, logical: &[Piece], rows: &[Vec<Piece>]) {
        let indent = wrap::pieces_width(&self.prefix(false));
        let Some(joins) = &mut self.joins else {
            return;
        };
        let full = text_of(logical);
        // `next`: past the last row; `end`: the same without the row's trailing spaces, which
        // `emit` drops.
        let (mut next, mut end) = (0, 0);
        for (index, row) in rows.iter().enumerate() {
            let text = text_of(row);
            let rest = full.get(next..).unwrap_or_default();
            let start = if rest.starts_with(&text) {
                next
            } else {
                next + rest.len() - rest.trim_start().len()
            };
            if index > 0 {
                let gap = full.get(end..start).unwrap_or_default().to_owned();
                joins.insert(at + index, Join { gap, indent });
            }
            next = start + text.len();
            end = start + text.trim_end_matches(' ').len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_keep_the_spaces_they_took_and_the_indent_they_added() {
        let gaps = |text, width| -> Vec<(usize, String, usize)> {
            joins(text, width)
                .into_iter()
                .map(|(row, join)| (row, join.gap, join.indent))
                .collect()
        };
        assert_eq!(gaps("one two\nthree", 20), []);
        assert_eq!(gaps("one  two", 5), [(1, "  ".to_owned(), 0)]);
        assert_eq!(gaps("abcdefgh", 5), [(1, String::new(), 0)]);
        assert_eq!(gaps("> - ab cd", 6), [(1, " ".to_owned(), 4)]);
        // The fence is row 0; the space at the end of a full row of code is not lost.
        assert_eq!(gaps("```\nabcd efgh\nx\n```", 5), [(2, " ".to_owned(), 0)]);
    }
}
