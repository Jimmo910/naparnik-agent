//! Screen geometry of the field: how the text wraps into rows of a given width, where the cursor
//! is on screen and where Up/Down move it. Shared by rendering and by the Up/Down keys, so the
//! cursor moves over the rows the user sees.

use std::cell::{Ref, RefCell};

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// One screen row of the field: the byte range of the text shown on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

/// One editor owns the rows for its current text and the last width.
#[derive(Debug, Default)]
pub(super) struct Cache {
    layout: RefCell<(usize, Vec<Row>)>,
}

impl Clone for Cache {
    fn clone(&self) -> Self {
        // History and drafts only need the editor, not its screen geometry.
        Self::default()
    }
}

impl Cache {
    pub(super) fn get(&self, text: &str, width: usize) -> Ref<'_, [Row]> {
        if self.layout.borrow().0 != width {
            *self.layout.borrow_mut() = (width, rows(text, width));
        }
        Ref::map(self.layout.borrow(), |(_, rows)| rows.as_slice())
    }

    pub(super) fn invalidate(&mut self) {
        self.layout.get_mut().0 = 0;
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static WRAPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Splits `text` into rows at most `width` columns wide (at least 1). Each line wraps at
/// grapheme boundaries, by display width (wide characters take two columns, a character wider
/// than the row gets a row of its own). A line that exactly fills its last row gets an extra
/// empty row: a cursor after it is shown there instead of past the right edge.
pub(crate) fn rows(text: &str, width: usize) -> Vec<Row> {
    #[cfg(test)]
    WRAPS.with(|count| count.set(count.get() + 1));
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut line_start = 0;
    for line in text.split('\n') {
        let mut start = line_start;
        let mut col = 0;
        for (i, g) in line.grapheme_indices(true) {
            let w = g.width();
            if col > 0 && col + w > width {
                rows.push(Row {
                    start,
                    end: line_start + i,
                });
                start = line_start + i;
                col = 0;
            }
            col += w;
        }
        let end = line_start + line.len();
        rows.push(Row { start, end });
        if col >= width {
            rows.push(Row { start: end, end });
        }
        line_start = end + 1;
    }
    rows
}

/// The row is the last one of its line (the next row starts after a `\n`, or there is none).
fn is_line_end(rows: &[Row], index: usize) -> bool {
    rows.get(index + 1)
        .is_none_or(|next| next.start != rows[index].end)
}

/// Row index and display column of the byte offset `pos`.
pub(crate) fn locate(text: &str, rows: &[Row], pos: usize) -> (usize, usize) {
    let index = rows
        .partition_point(|row| row.start <= pos)
        .saturating_sub(1);
    let col = rows.get(index).and_then(|row| text.get(row.start..pos));
    (index, col.map_or(0, UnicodeWidthStr::width))
}

/// Byte offset in row `index` closest to display column `col` (not past it). The end of a row
/// that is not the last of its line is the start of the next row, so the offset stops before
/// the row's last grapheme there.
pub(crate) fn offset_at(text: &str, rows: &[Row], index: usize, col: usize) -> usize {
    let row = rows[index];
    let mut acc = 0;
    let mut last = row.start;
    for (i, g) in text[row.start..row.end].grapheme_indices(true) {
        let w = g.width();
        if acc + w > col {
            return row.start + i;
        }
        acc += w;
        last = row.start + i;
    }
    if is_line_end(rows, index) {
        row.end
    } else {
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts<'a>(text: &'a str, rows: &[Row]) -> Vec<&'a str> {
        rows.iter().map(|r| &text[r.start..r.end]).collect()
    }

    #[test]
    fn lines_wrap_by_display_width() {
        let text = "abcdefg\nпривет мир";
        assert_eq!(
            texts(text, &rows(text, 3)),
            ["abc", "def", "g", "при", "вет", " ми", "р"]
        );
        // A wide character that does not fit starts the next row.
        let text = "ab中文c";
        assert_eq!(texts(text, &rows(text, 3)), ["ab", "中", "文c", ""]);
        // Wider than the row: a row of its own, no endless loop.
        let text = "中a";
        assert_eq!(texts(text, &rows(text, 1)), ["中", "a", ""]);
        assert_eq!(texts("", &rows("", 5)), [""]);
    }

    #[test]
    fn a_full_last_row_gets_an_empty_row_for_the_cursor() {
        let text = "abc\nde";
        let r = rows(text, 3);
        assert_eq!(texts(text, &r), ["abc", "", "de"]);
        assert_eq!(locate(text, &r, 3), (1, 0));
        assert_eq!(locate(text, &r, 6), (2, 2));
        // Within a line the end of a full row is the start of the next one.
        let text = "abcdef";
        let r = rows(text, 3);
        assert_eq!(locate(text, &r, 3), (1, 0));
        assert_eq!(locate(text, &r, 6), (2, 0));
    }

    #[test]
    fn locate_counts_columns_by_display_width() {
        let text = "中文ab";
        let r = rows(text, 10);
        assert_eq!(locate(text, &r, 3), (0, 2));
        assert_eq!(locate(text, &r, 6), (0, 4));
        assert_eq!(locate(text, &r, 8), (0, 6));
    }

    #[test]
    fn offset_at_keeps_the_column_and_stays_in_the_row() {
        let text = "中文ab\nx";
        let r = rows(text, 10);
        assert_eq!(offset_at(text, &r, 0, 0), 0);
        assert_eq!(offset_at(text, &r, 0, 1), 0); // inside the first wide char
        assert_eq!(offset_at(text, &r, 0, 2), 3);
        assert_eq!(offset_at(text, &r, 0, 9), 8); // past the end of the line
        assert_eq!(offset_at(text, &r, 1, 5), 10);
        // The end of a wrapped row is the next row's start: stop before its last grapheme.
        let text = "abcdef";
        let r = rows(text, 3);
        assert_eq!(offset_at(text, &r, 0, 3), 2);
    }
}
