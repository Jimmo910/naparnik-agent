//! Width-aware wrapping of styled text. Widths are terminal columns by `unicode-width` (the same
//! crate ratatui measures with), text is cut only between grapheme clusters, so Cyrillic letters,
//! combining marks, CJK characters and emoji are never split or miscounted.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

/// A run of text with one style.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Piece {
    pub(crate) text: String,
    pub(crate) style: Style,
    // Populated only by opt-in source navigation.
    pub(crate) origin: Option<usize>,
}

impl Piece {
    pub(crate) fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
            origin: None,
        }
    }
}

/// Display width of `text` in terminal columns.
pub(crate) fn width(text: &str) -> usize {
    text.width()
}

/// Display width of a run of pieces.
pub(crate) fn pieces_width(pieces: &[Piece]) -> usize {
    pieces.iter().map(|p| width(&p.text)).sum()
}

/// One grapheme cluster with its style and width.
#[derive(Clone, Copy)]
struct Grapheme<'a> {
    text: &'a str,
    style: Style,
    width: usize,
    origin: Option<usize>,
}

fn graphemes(pieces: &[Piece]) -> Vec<Grapheme<'_>> {
    pieces
        .iter()
        .flat_map(|p| {
            p.text.grapheme_indices(true).map(|(byte, g)| Grapheme {
                text: g,
                style: p.style,
                width: width(g),
                origin: p.origin.map(|start| start + byte),
            })
        })
        .collect()
}

fn is_space(g: &Grapheme<'_>) -> bool {
    g.text.chars().all(char::is_whitespace)
}

/// Joins neighbouring graphemes of the same style back into pieces.
fn merge(line: Vec<Grapheme<'_>>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for g in line {
        match out.last_mut() {
            Some(last)
                if last.style == g.style
                    && last.origin.map(|start| start + last.text.len()) == g.origin =>
            {
                last.text.push_str(g.text);
            }
            _ => {
                let mut piece = Piece::new(g.text, g.style);
                piece.origin = g.origin;
                out.push(piece);
            }
        }
    }
    out
}

/// Word wrap to `width` columns: breaks at spaces (dropped at the break) and around wide
/// characters (CJK text has no spaces); a word longer than the width is cut between graphemes.
/// Always returns at least one (possibly empty) line.
pub(crate) fn word_wrap(pieces: &[Piece], width: usize) -> Vec<Vec<Piece>> {
    let width = width.max(1);
    let gs = graphemes(pieces);
    let mut lines: Vec<Vec<Grapheme<'_>>> = Vec::new();
    let mut line: Vec<Grapheme<'_>> = Vec::new();
    let mut line_w = 0;
    let mut space: Vec<Grapheme<'_>> = Vec::new();
    let mut i = 0;
    while i < gs.len() {
        if is_space(&gs[i]) {
            let start = i;
            while i < gs.len() && is_space(&gs[i]) {
                i += 1;
            }
            if line.is_empty() && lines.is_empty() {
                // Leading spaces of the first line are kept (indentation of HTML or code-like text).
                line_w += gs[start..i].iter().map(|g| g.width).sum::<usize>();
                line.extend_from_slice(&gs[start..i]);
            } else if !line.is_empty() {
                space = gs[start..i].to_vec();
            }
            continue;
        }
        // A word: a wide grapheme alone, or a run of narrow non-space graphemes.
        let start = i;
        if gs[i].width >= 2 {
            i += 1;
        } else {
            while i < gs.len() && !is_space(&gs[i]) && gs[i].width < 2 {
                i += 1;
            }
        }
        let word = &gs[start..i];
        let word_w: usize = word.iter().map(|g| g.width).sum();
        let space_w: usize = space.iter().map(|g| g.width).sum();
        if line_w + space_w + word_w <= width {
            line.append(&mut space);
            line.extend_from_slice(word);
            line_w += space_w + word_w;
        } else if word_w <= width {
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            space.clear();
            line.extend_from_slice(word);
            line_w = word_w;
        } else {
            // Longer than a whole line: fill the rest of this line, then cut.
            if !line.is_empty() && line_w + space_w < width {
                line.append(&mut space);
                line_w += space_w;
            } else if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                line_w = 0;
            }
            space.clear();
            for g in word {
                if line_w + g.width > width && !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                    line_w = 0;
                }
                line_w += g.width;
                line.push(*g);
            }
        }
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines.into_iter().map(merge).collect()
}

/// Hard wrap to `width` columns between graphemes, spaces kept (code). At least one line.
pub(crate) fn char_wrap(pieces: &[Piece], width: usize) -> Vec<Vec<Piece>> {
    let width = width.max(1);
    let mut lines: Vec<Vec<Grapheme<'_>>> = Vec::new();
    let mut line: Vec<Grapheme<'_>> = Vec::new();
    let mut line_w = 0;
    for g in graphemes(pieces) {
        if line_w + g.width > width && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            line_w = 0;
        }
        line_w += g.width;
        line.push(g);
    }
    lines.push(line);
    lines.into_iter().map(merge).collect()
}

/// A ratatui line of the pieces.
pub(crate) fn to_line(pieces: Vec<Piece>) -> Line<'static> {
    Line::from(
        pieces
            .into_iter()
            .filter(|p| !p.text.is_empty())
            .map(|p| Span::styled(p.text, p.style))
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Vec<Piece>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.iter().map(|p| p.text.as_str()).collect())
            .collect()
    }

    fn plain(text: &str) -> Vec<Piece> {
        vec![Piece::new(text, Style::default())]
    }

    #[test]
    fn words_move_to_the_next_line_whole() {
        let lines = word_wrap(&plain("Привет мир и всем"), 10);
        assert_eq!(texts(&lines), ["Привет мир", "и всем"]);
    }

    #[test]
    fn a_long_word_is_cut_between_graphemes() {
        let lines = word_wrap(&plain("ааааааааа"), 4);
        assert_eq!(texts(&lines), ["аааа", "аааа", "а"]);
    }

    #[test]
    fn wide_characters_break_anywhere_and_count_two_columns() {
        let lines = word_wrap(&plain("中文字符测试"), 5);
        assert_eq!(texts(&lines), ["中文", "字符", "测试"]);
        let lines = char_wrap(&plain("ab中cd"), 3);
        assert_eq!(texts(&lines), ["ab", "中c", "d"]);
        // A letter with a combining accent is one grapheme of one column and is never split.
        let lines = char_wrap(&plain("ае\u{301}б"), 2);
        assert_eq!(texts(&lines), ["ае\u{301}", "б"]);
    }

    #[test]
    fn styles_survive_wrapping() {
        let bold = Style::new().add_modifier(ratatui::style::Modifier::BOLD);
        let pieces = vec![
            Piece::new("один ", Style::default()),
            Piece::new("два три", bold),
        ];
        let lines = word_wrap(&pieces, 8);
        assert_eq!(texts(&lines), ["один два", "три"]);
        assert_eq!(lines[0][1], Piece::new("два", bold));
        assert_eq!(lines[1][0], Piece::new("три", bold));
    }
}
