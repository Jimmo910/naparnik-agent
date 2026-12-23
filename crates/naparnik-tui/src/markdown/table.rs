//! Table layout: column widths by display width, long cells wrapped inside their column, and a
//! one-record-per-block layout when the terminal is too narrow for the columns.

use pulldown_cmark::Alignment;
use ratatui::style::{Modifier, Style};

use super::wrap::{self, Piece};

/// Between two columns.
const SEPARATOR: &str = " │ ";
/// The narrowest a column may get before the table switches to records.
const MIN_COLUMN: usize = 3;

/// Cells of a table collected from parser events.
#[derive(Default)]
pub(crate) struct Table {
    aligns: Vec<Alignment>,
    /// `(is_header, cells)`.
    rows: Vec<(bool, Vec<Vec<Piece>>)>,
    row: Vec<Vec<Piece>>,
    cell: Vec<Piece>,
    head: bool,
}

impl Table {
    pub(crate) fn new(aligns: Vec<Alignment>) -> Self {
        Self {
            aligns,
            ..Self::default()
        }
    }

    pub(crate) fn start_row(&mut self, head: bool) {
        self.head = head;
        self.row.clear();
    }

    pub(crate) fn start_cell(&mut self) {
        self.cell.clear();
    }

    pub(crate) fn push(&mut self, piece: Piece) {
        self.cell.push(piece);
    }

    pub(crate) fn end_cell(&mut self) {
        let cell = std::mem::take(&mut self.cell);
        self.row.push(cell);
    }

    pub(crate) fn end_row(&mut self) {
        let row = std::mem::take(&mut self.row);
        self.rows.push((self.head, row));
    }

    /// Lines of the table at most `width` columns wide (unless even one column per cell does not
    /// fit).
    pub(crate) fn layout(&self, width: usize, border: Style) -> Vec<Vec<Piece>> {
        let columns = self
            .rows
            .iter()
            .map(|(_, cells)| cells.len())
            .chain([self.aligns.len()])
            .max()
            .unwrap_or(0);
        if columns == 0 {
            return Vec::new();
        }
        let sep_w = wrap::width(SEPARATOR);
        let budget = width.saturating_sub(sep_w * (columns - 1));
        if budget < MIN_COLUMN * columns {
            return self.records(width, border);
        }
        let natural: Vec<usize> = (0..columns)
            .map(|c| {
                self.rows
                    .iter()
                    .map(|(_, cells)| cells.get(c).map_or(0, |cell| wrap::pieces_width(cell)))
                    .max()
                    .unwrap_or(0)
                    .max(1)
            })
            .collect();
        let widths = fit(&natural, budget);
        let mut out = Vec::new();
        for (head, cells) in &self.rows {
            let wrapped: Vec<Vec<Vec<Piece>>> = (0..columns)
                .map(|c| {
                    let cell = cells
                        .get(c)
                        .map(|cell| header(cell, *head))
                        .unwrap_or_default();
                    wrap::word_wrap(&cell, widths[c])
                })
                .collect();
            let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
            for k in 0..height {
                let mut line = Vec::new();
                for (c, cell_lines) in wrapped.iter().enumerate() {
                    if c > 0 {
                        line.push(Piece::new(SEPARATOR, border));
                    }
                    let content = cell_lines.get(k).cloned().unwrap_or_default();
                    let align = self.aligns.get(c).copied().unwrap_or(Alignment::None);
                    pad(&mut line, content, widths[c], align);
                }
                out.push(line);
            }
            if *head {
                let rule: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
                out.push(vec![Piece::new(rule.join("─┼─"), border)]);
            }
        }
        out
    }

    /// Too narrow for columns: each body row as `Header: value` lines, rows separated by a rule.
    fn records(&self, width: usize, border: Style) -> Vec<Vec<Piece>> {
        let names: Vec<Vec<Piece>> = self
            .rows
            .iter()
            .find(|(head, _)| *head)
            .map(|(_, cells)| cells.iter().map(|cell| header(cell, true)).collect())
            .unwrap_or_default();
        let mut out = Vec::new();
        for (i, (_, cells)) in self.rows.iter().filter(|(head, _)| !*head).enumerate() {
            if i > 0 {
                out.push(vec![Piece::new("─".repeat(width.max(1)), border)]);
            }
            for (c, cell) in cells.iter().enumerate() {
                let mut text = names.get(c).cloned().unwrap_or_default();
                if !text.is_empty() {
                    text.push(Piece::new(": ", Style::new().add_modifier(Modifier::BOLD)));
                }
                text.extend(cell.iter().cloned());
                out.extend(wrap::word_wrap(&text, width));
            }
        }
        out
    }
}

/// Header cells are bold.
fn header(cell: &[Piece], head: bool) -> Vec<Piece> {
    cell.iter()
        .map(|p| {
            let style = if head {
                p.style.add_modifier(Modifier::BOLD)
            } else {
                p.style
            };
            let mut piece = p.clone();
            piece.style = style;
            piece
        })
        .collect()
}

/// Pads `content` to `width` columns by the column's alignment.
fn pad(line: &mut Vec<Piece>, content: Vec<Piece>, width: usize, align: Alignment) {
    let free = width.saturating_sub(wrap::pieces_width(&content));
    let (left, right) = match align {
        Alignment::Right => (free, 0),
        Alignment::Center => (free / 2, free - free / 2),
        Alignment::Left | Alignment::None => (0, free),
    };
    if left > 0 {
        line.push(Piece::new(" ".repeat(left), Style::default()));
    }
    line.extend(content);
    if right > 0 {
        line.push(Piece::new(" ".repeat(right), Style::default()));
    }
}

/// Column widths within `budget`: narrow columns keep their natural width, the rest share what
/// is left equally.
fn fit(natural: &[usize], budget: usize) -> Vec<usize> {
    if natural.iter().sum::<usize>() <= budget {
        return natural.to_vec();
    }
    let mut widths = vec![0; natural.len()];
    let mut open: Vec<usize> = (0..natural.len()).collect();
    let mut remaining = budget;
    loop {
        let share = remaining / open.len().max(1);
        let (narrow, wide): (Vec<usize>, Vec<usize>) =
            open.iter().partition(|&&c| natural[c] <= share);
        if narrow.is_empty() {
            let extra = remaining - share * wide.len();
            for (i, c) in wide.iter().enumerate() {
                widths[*c] = share + usize::from(i < extra);
            }
            return widths;
        }
        for c in narrow {
            widths[c] = natural[c];
            remaining -= natural[c];
        }
        open = wide;
        if open.is_empty() {
            return widths;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_narrow_columns_and_shares_the_rest() {
        assert_eq!(fit(&[3, 4], 20), [3, 4]);
        assert_eq!(fit(&[3, 40, 30], 23), [3, 10, 10]);
        assert_eq!(fit(&[50, 50], 21), [11, 10]);
    }
}
