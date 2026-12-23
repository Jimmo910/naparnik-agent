//! Syntax highlighting of fenced code: syntect with the two-face syntax set (pure Rust regexes,
//! no onig) plus our own minimal 1C (BSL) grammar, and the two-face `ansi` theme, whose colors
//! are indices of the terminal's 16-color palette, so code follows the user's terminal theme.

use std::sync::LazyLock;

use ratatui::style::{Color, Modifier, Style};
use syntect::highlighting::{FontStyle, HighlightIterator, HighlightState, Highlighter, Theme};
use syntect::parsing::{ParseState, ScopeStack, SyntaxDefinition, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;
use two_face::theme::EmbeddedThemeName;

use super::wrap::Piece;

/// The 1C:Enterprise grammar (keywords in Russian and English spelling).
const BSL_SYNTAX: &str = include_str!("bsl.sublime-syntax");
/// `name:` in [`BSL_SYNTAX`].
const BSL_NAME: &str = "1C (BSL)";
/// Fence languages that mean 1C besides the file extensions of the grammar (`1с` with a
/// Cyrillic "с" too).
const BSL_ALIASES: &[&str] = &["1c", "1с", "1c-bsl", "bsl", "onescript", "1c:enterprise"];

/// Spaces a tab in code becomes (the terminal's own tab stops would break wrapping).
const TAB: &str = "    ";

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(|| {
    let base = two_face::syntax::extra_newlines();
    match SyntaxDefinition::load_from_str(BSL_SYNTAX, true, None) {
        Ok(bsl) => {
            let mut builder = base.into_builder();
            builder.add(bsl);
            builder.build()
        }
        // Covered by a test; without the grammar 1C code is shown plain.
        Err(_) => base,
    }
});

static THEME: LazyLock<Theme> = LazyLock::new(|| {
    two_face::theme::extra()
        .get(EmbeddedThemeName::Ansi)
        .clone()
});

/// The grammar for a fence language (`rust`, `bsl`, `1с`, `py`, ...), `None` if unknown.
pub(crate) fn find_syntax(lang: &str) -> Option<&'static SyntaxReference> {
    let lang = lang.trim().to_lowercase();
    if lang.is_empty() {
        return None;
    }
    let set: &'static SyntaxSet = &SYNTAXES;
    if BSL_ALIASES.contains(&lang.as_str()) {
        return set.find_syntax_by_name(BSL_NAME);
    }
    set.find_syntax_by_token(&lang)
}

/// One list of pieces per line of `code`; plain (no styles) for an unknown language.
pub(crate) fn highlight(code: &str, lang: &str) -> Vec<Vec<Piece>> {
    let mut highlighter = LineHighlighter::new(lang);
    LinesWithEndings::from(code)
        .map(|line| highlighter.line(line))
        .collect()
}

/// Highlights code line by line, keeping the grammar state between lines, so a code block that
/// grows can be highlighted one new line at a time (the streaming renderer's open fence).
#[derive(Debug)]
pub(crate) struct LineHighlighter {
    highlighter: Highlighter<'static>,
    /// Parser and highlighter state after the lines seen so far; `None` for an unknown language.
    state: Option<(ParseState, HighlightState)>,
}

impl LineHighlighter {
    pub(crate) fn new(lang: &str) -> Self {
        let theme: &'static Theme = &THEME;
        let highlighter = Highlighter::new(theme);
        let state = find_syntax(lang).map(|syntax| {
            let start = HighlightState::new(&highlighter, ScopeStack::new());
            (ParseState::new(syntax), start)
        });
        Self { highlighter, state }
    }

    /// The pieces of the next line (with its `\n`, or without it for the last line).
    pub(crate) fn line(&mut self, line: &str) -> Vec<Piece> {
        super::count_work(line.len());
        match &mut self.state {
            Some((parse, highlight)) => highlight_line(&self.highlighter, parse, highlight, line),
            None => plain(line),
        }
    }

    /// The pieces `line` would get as the next line, without moving past it (a line still being
    /// streamed).
    pub(crate) fn peek(&self, line: &str) -> Vec<Piece> {
        super::count_work(line.len());
        match &self.state {
            Some((parse, highlight)) => {
                let (mut parse, mut highlight) = (parse.clone(), highlight.clone());
                highlight_line(&self.highlighter, &mut parse, &mut highlight, line)
            }
            None => plain(line),
        }
    }
}

fn highlight_line(
    highlighter: &Highlighter<'_>,
    parse: &mut ParseState,
    highlight: &mut HighlightState,
    line: &str,
) -> Vec<Piece> {
    let Ok(ops) = parse.parse_line(line, &SYNTAXES) else {
        return plain(line);
    };
    HighlightIterator::new(highlight, &ops, line, highlighter)
        .filter_map(|(style, text)| {
            let text = text.trim_end_matches('\n');
            (!text.is_empty()).then(|| Piece::new(text.replace('\t', TAB), convert(style)))
        })
        .collect()
}

/// A line without styles.
fn plain(line: &str) -> Vec<Piece> {
    vec![Piece::new(
        line.trim_end_matches('\n').replace('\t', TAB),
        Style::default(),
    )]
}

fn convert(style: syntect::highlighting::Style) -> Style {
    let mut out = Style::default();
    if let Some(color) = ansi_color(style.foreground) {
        out = out.fg(color);
    }
    if style.font_style.contains(FontStyle::BOLD) {
        out = out.add_modifier(Modifier::BOLD);
    }
    if style.font_style.contains(FontStyle::ITALIC) {
        out = out.add_modifier(Modifier::ITALIC);
    }
    if style.font_style.contains(FontStyle::UNDERLINE) {
        out = out.add_modifier(Modifier::UNDERLINED);
    }
    out
}

/// The `ansi` theme encodes a palette index as `r` with alpha 0 (alpha 1: the default color).
/// Anything that is not a palette index gets no color ([`crate::theme::palette`]).
fn ansi_color(color: syntect::highlighting::Color) -> Option<Color> {
    if color.a != 0 {
        return None;
    }
    crate::theme::palette(color.r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bsl_grammar_loads_and_is_found_by_its_aliases() {
        for lang in ["bsl", "1c", "1С", "BSL", "os"] {
            let syntax = find_syntax(lang).map(|s| s.name.as_str());
            assert_eq!(syntax, Some(BSL_NAME), "{lang}");
        }
        assert!(find_syntax("rust").is_some());
        assert!(find_syntax("нет-такого").is_none());
        assert!(find_syntax("").is_none());
    }

    #[test]
    fn bsl_keywords_in_both_spellings_and_any_case_are_colored() {
        let colored = |code: &str, word: &str| {
            highlight(code, "bsl")
                .concat()
                .into_iter()
                .any(|p| p.text == word && p.style.fg.is_some())
        };
        assert!(colored("Процедура Тест() Экспорт\n", "Процедура"));
        assert!(colored("Если А Тогда\n", "Если"));
        assert!(colored("если а тогда\n", "если"));
        assert!(colored("Procedure Test() Export\n", "Procedure"));
        assert!(colored("If A Then\n", "If"));
        // A keyword inside an identifier is not a keyword.
        assert!(!colored("ЕслиБы = 1;\n", "Если"));
    }

    #[test]
    fn unknown_language_is_plain_and_tabs_are_expanded() {
        let lines = highlight("a\tb\nвторая\n", "нет-такого");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], [Piece::new("a    b", Style::default())]);
        assert_eq!(lines[1], [Piece::new("вторая", Style::default())]);
    }

    #[test]
    fn line_by_line_highlighting_matches_the_whole_block() {
        let code =
            "Процедура А()\n    // Если\n    Текст = \"Если\n    |Тогда\";\nКонецПроцедуры\nхвост";
        let whole = highlight(code, "bsl");
        let mut lines = LineHighlighter::new("bsl");
        let mut by_line = Vec::new();
        for line in LinesWithEndings::from(code) {
            // A peek neither changes the state nor differs from taking the line.
            let peeked = lines.peek(line);
            let taken = lines.line(line);
            assert_eq!(peeked, taken);
            by_line.push(taken);
        }
        assert_eq!(by_line, whole);
        assert_eq!(whole.len(), 6);
    }

    #[test]
    fn only_palette_colors_come_out() {
        let rgb = syntect::highlighting::Color {
            r: 10,
            g: 20,
            b: 30,
            a: 255,
        };
        assert_eq!(ansi_color(rgb), None);
        let red = syntect::highlighting::Color {
            r: 1,
            g: 0,
            b: 0,
            a: 0,
        };
        assert_eq!(ansi_color(red), Some(Color::Red));
    }
}
