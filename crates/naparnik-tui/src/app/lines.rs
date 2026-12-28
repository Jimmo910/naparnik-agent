//! Fitting styled lines to the terminal width: wrapping by display width and cutting with an
//! ellipsis. Text is measured by grapheme clusters with the width of the whole cluster (an emoji
//! with the VS16 selector is two columns, a CJK character two, a combining mark nothing), the
//! way ratatui measures a line, so a fitted line never spills over. Lines in the history must
//! already fit, because `Terminal::insert_before` gets the number of rows up front.

use ratatui::layout::Alignment;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

/// The alignment of a row that only continues the row above: it is drawn like a row without one,
/// and copying joins the two again.
pub(crate) const CONTINUES: Option<Alignment> = Some(Alignment::Left);

/// `line` broken into lines of at most `width` columns (grapheme clusters are never split; one
/// wider than the whole width gets a line of its own).
pub(crate) fn wrap(line: Line<'static>, width: u16) -> Vec<Line<'static>> {
    wrap_hanging(line, width, 0)
}

/// Preserve the first row's original prefix and indent each continuation.
pub(crate) fn wrap_hanging(
    line: Line<'static>,
    width: u16,
    continuation: u16,
) -> Vec<Line<'static>> {
    let width = usize::from(width.max(1));
    let style = line.style;
    let mut out = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for span in line.spans {
        let mut piece = String::new();
        for g in span.content.graphemes(true) {
            let w = g.width();
            if used + w > width && used > 0 {
                if !piece.is_empty() {
                    current.push(Span::styled(std::mem::take(&mut piece), span.style));
                }
                out.push(Line::from(std::mem::take(&mut current)).style(style));
                used = start_continuation(&mut current, continuation, width, w);
            }
            piece.push_str(g);
            used += w;
        }
        if !piece.is_empty() {
            current.push(Span::styled(piece, span.style));
        }
    }
    out.push(Line::from(current).style(style));
    for row in out.iter_mut().skip(1) {
        row.alignment = CONTINUES;
    }
    out
}

fn start_continuation(
    row: &mut Vec<Span<'static>>,
    continuation: u16,
    width: usize,
    grapheme_width: usize,
) -> usize {
    let indent = usize::from(continuation).min(width.saturating_sub(grapheme_width.max(1)));
    if continuation > 0 {
        row.push(Span::raw(" ".repeat(indent)));
    }
    indent
}

/// Every line of `lines` wrapped to `width`.
pub(crate) fn wrap_all(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    lines.into_iter().flat_map(|l| wrap(l, width)).collect()
}

/// `text` in rows of whole words within `width` columns; a longer word keeps a row of its own.
pub(crate) fn wrap_words(text: &str, width: u16) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    for word in text.split(' ') {
        match rows.last_mut() {
            Some(row) if row.width() + 1 + word.width() <= usize::from(width) => {
                row.push(' ');
                row.push_str(word);
            }
            _ => rows.push(word.to_owned()),
        }
    }
    rows
}

/// Preserve paragraph breaks and split a word by grapheme only if it cannot fit alone.
pub(super) fn question_lines(text: &str, width: u16) -> Vec<Line<'static>> {
    text.lines()
        .flat_map(|s| wrap_words(s, width))
        .flat_map(|row| wrap(Line::from(row), width))
        .collect()
}

/// `line` cut to `width` columns; a cut line ends with `…`.
pub(crate) fn truncate(line: Line<'static>, width: u16) -> Line<'static> {
    let width = usize::from(width);
    if line.width() <= width {
        return line;
    }
    let style = line.style;
    let mut spans = Vec::new();
    let mut used = 0;
    let budget = width.saturating_sub(1);
    'outer: for span in line.spans {
        let mut piece = String::new();
        for g in span.content.graphemes(true) {
            let w = g.width();
            if used + w > budget {
                if !piece.is_empty() {
                    spans.push(Span::styled(piece, span.style));
                }
                break 'outer;
            }
            piece.push_str(g);
            used += w;
        }
        spans.push(Span::styled(piece, span.style));
    }
    if width > 0 {
        spans.push(Span::raw("…"));
    }
    Line::from(spans).style(style)
}

/// [`truncate`] that keeps the last span (the result mark of a call): what is before it is cut.
/// The span itself is cut only when it alone is wider than `width`.
pub(crate) fn truncate_keeping_end(mut line: Line<'static>, width: u16) -> Line<'static> {
    if line.width() <= usize::from(width) {
        return line;
    }
    let Some(end) = line.spans.pop() else {
        return line;
    };
    let room = width.saturating_sub(u16::try_from(end.width()).unwrap_or(u16::MAX));
    let mut cut = truncate(line, room);
    cut.spans.push(end);
    truncate(cut, width)
}

/// The plain text of `line` (for tests and widths).
#[cfg(test)]
pub(crate) fn plain(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_counts_wide_characters_twice() {
        let lines = wrap(Line::from("ab界cd"), 3);
        let texts: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(texts, ["ab", "界c", "d"]);
        let lines = wrap(Line::from("привет"), 4);
        let texts: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(texts, ["прив", "ет"]);
        assert_eq!(wrap(Line::from(""), 5).len(), 1);
    }

    #[test]
    fn truncation_ends_with_an_ellipsis() {
        assert_eq!(plain(&truncate(Line::from("abcdef"), 4)), "abc…");
        assert_eq!(plain(&truncate(Line::from("abc"), 4)), "abc");
        assert_eq!(plain(&truncate(Line::from("界界界"), 4)), "界…");
    }

    #[test]
    fn the_end_span_survives_the_cut() {
        let cut = |width| {
            let line = Line::from(vec![Span::raw("界界界界"), Span::raw(" ✓")]);
            plain(&truncate_keeping_end(line, width))
        };
        assert_eq!(cut(10), "界界界界 ✓");
        assert_eq!(cut(7), "界界… ✓");
        assert_eq!(cut(6), "界… ✓");
        assert_eq!(cut(3), "… ✓");
        assert_eq!(cut(2), " ✓");
        assert_eq!(cut(1), "…");
    }

    /// An emoji with VS16 is one two-column cluster (not 1 + 0 columns), next to CJK.
    #[test]
    fn emoji_with_vs16_and_cjk_are_measured_by_display_width() {
        let heart = "\u{2764}\u{fe0f}";
        let texts: Vec<String> = wrap(Line::from(format!("a{heart}b")), 2)
            .iter()
            .map(plain)
            .collect();
        assert_eq!(texts, ["a", heart, "b"]);
        let mixed = format!("界{heart}界{heart}");
        let lines = wrap(Line::from(mixed), 5);
        let texts: Vec<String> = lines.iter().map(plain).collect();
        assert_eq!(texts, [format!("界{heart}"), format!("界{heart}")]);
        assert!(lines.iter().all(|l| l.width() <= 5));
        let cut = truncate(Line::from(format!("{heart}{heart}{heart}")), 4);
        assert_eq!(plain(&cut), format!("{heart}…"));
        assert!(cut.width() <= 4);
        let cut = truncate(Line::from(format!("界{heart}界")), 5);
        assert_eq!(plain(&cut), format!("界{heart}…"));
    }
}
