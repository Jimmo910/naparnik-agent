//! Text from the model or the server made safe for a terminal. Shared by every front end: the
//! line renderer of `naparnik-cli` and the TUI of `naparnik-tui` escape control characters the
//! same way, so neither ever writes raw model bytes to the terminal.

use std::borrow::Cow;

mod as_written;
mod diff;

pub use as_written::{AsWritten, as_written};
pub use diff::diff_prefixes;

/// U+FE0E: after an emoji character it asks for the text look.
const TEXT_LOOK: char = '\u{FE0E}';
/// U+FE0F: after an emoji character it asks for the emoji look.
const EMOJI_LOOK: char = '\u{FE0F}';
/// U+200D: it joins an emoji to the next one into one picture.
const JOINER: char = '\u{200D}';
/// U+20E3: the box of a keycap, after a digit, `#` or `*` and U+FE0F.
const KEYCAP: char = '\u{20E3}';

/// Text for the terminal: C0 and C1 control characters (ESC, CR, BEL, DEL, CSI, ...) except `\n`
/// and `\t` become a visible `\x1b`-style escape, so text from the model or the server cannot move
/// the cursor, erase lines or rewrite what the user sees. Bidi controls and invisible characters
/// are escaped the same way (`\x202e`), so a command shown for approval cannot read differently
/// from what runs and no text hides in it. U+FE0E, U+FE0F and U+200D stay where an emoji has
/// them. `--json` output is escaped by JSON itself and does not go through this.
pub fn sanitize(text: &str) -> Cow<'_, str> {
    rewrite(text, 0, show)
}

/// [`sanitize`] that drops the characters instead of showing them: for titles and short
/// descriptions.
pub fn strip(text: &str) -> Cow<'_, str> {
    rewrite(text, 0, |_, _| {})
}

/// Whether [`sanitize`] changes `text`.
pub fn hides(text: &str) -> bool {
    hidden(text).next().is_some()
}

/// Where the byte `at` of `text` is in `sanitize(text)`; `None` inside a character.
pub fn sanitized_offset(text: &str, at: usize) -> Option<usize> {
    let before = text.get(..at)?.len();
    let escaped = hidden(text).take_while(|&(found, _)| found < at);
    Some(escaped.fold(before, |len, (_, c)| len + escape(c).len() - c.len_utf8()))
}

/// [`sanitize`] for the next piece of a streamed text, the model's answer: `before` is what came
/// earlier, as it was received; only its last two characters are looked at. A U+FE0F at the end
/// of a piece passes after a digit, `#` or `*` too: the box of the keycap may come next.
pub fn sanitize_piece(before: &str, piece: &str) -> String {
    let start = before.char_indices().rev().nth(1).map_or(0, |(at, _)| at);
    let tail = &before[start..];
    let mut text = format!("{tail}{piece}");
    // The box is lent for the look at the end and taken back.
    let open = piece.ends_with(EMOJI_LOOK);
    if open {
        text.push(KEYCAP);
    }
    let mut clean = rewrite(&text, tail.len(), show).into_owned();
    if open {
        clean.pop();
    }
    clean
}

/// The character as its code, the way [`sanitize`] shows it.
fn show(clean: &mut String, c: char) {
    clean.push_str(&escape(c));
}

fn escape(c: char) -> String {
    format!("\\x{:02x}", u32::from(c))
}

/// `text` from the byte `from` on, with `put` in place of every character that must not be shown.
/// What stands before `from` is only looked at.
fn rewrite(text: &str, from: usize, put: fn(&mut String, char)) -> Cow<'_, str> {
    let mut clean = String::new();
    let mut done = from;
    for (at, c) in hidden(text).skip_while(|&(at, _)| at < from) {
        clean.push_str(&text[done..at]);
        put(&mut clean, c);
        done = at + c.len_utf8();
    }
    if done == from {
        return Cow::Borrowed(&text[from..]);
    }
    clean.push_str(&text[done..]);
    Cow::Owned(clean)
}

/// The characters of `text` that must not be shown, with their byte offsets.
fn hidden(text: &str) -> impl Iterator<Item = (usize, char)> {
    text.char_indices()
        .filter(move |&(at, c)| is_unsafe(c) && !in_emoji(text, at, c))
}

/// A U+FE0E or U+FE0F directly after an emoji character, (c) or (r), or inside a keycap; a U+200D
/// after an emoji character, with its U+FE0F if it has one.
fn in_emoji(text: &str, at: usize, c: char) -> bool {
    let mut before = text[..at].chars().rev();
    let left = before.next();
    match c {
        TEXT_LOOK | EMOJI_LOOK => match left {
            Some('0'..='9' | '#' | '*') => text[at + c.len_utf8()..].starts_with(KEYCAP),
            other => other.is_some_and(takes_look),
        },
        JOINER => match left {
            // The U+FE0F must be in its place itself.
            Some(EMOJI_LOOK) => before.next().is_some_and(takes_look),
            other => other.is_some_and(is_emoji),
        },
        _ => false,
    }
}

/// A character that U+FE0E and U+FE0F may follow.
fn takes_look(c: char) -> bool {
    is_emoji(c) || matches!(c, '\u{00A9}' | '\u{00AE}')
}

/// The emoji characters and the blocks they fill, skin tones included. Between U+2190 and U+2BFF
/// only what Unicode's emoji-data.txt (UTS #51) marks as `Emoji`, save U+2600-U+27BF, taken
/// whole: around them are arrows, mathematical signs, box drawing and Braille.
fn is_emoji(c: char) -> bool {
    matches!(
        c,
        '\u{203C}'
            | '\u{2049}'
            | '\u{2122}'
            | '\u{2139}'
            | '\u{2194}'..='\u{2199}'
            | '\u{21A9}'..='\u{21AA}'
            | '\u{231A}'..='\u{231B}'
            | '\u{2328}'
            | '\u{23CF}'
            | '\u{23E9}'..='\u{23F3}'
            | '\u{23F8}'..='\u{23FA}'
            | '\u{24C2}'
            | '\u{25AA}'..='\u{25AB}'
            | '\u{25B6}'
            | '\u{25C0}'
            | '\u{25FB}'..='\u{25FE}'
            | '\u{2600}'..='\u{27BF}'
            | '\u{2934}'..='\u{2935}'
            | '\u{2B05}'..='\u{2B07}'
            | '\u{2B1B}'..='\u{2B1C}'
            | '\u{2B50}'
            | '\u{2B55}'
            | '\u{3030}'
            | '\u{303D}'
            | '\u{3297}'
            | '\u{3299}'
            | '\u{1F000}'..='\u{1FAFF}'
    )
}

/// How many characters of the model's reason a question shows ([`paragraph`]).
pub const REASON_CHARS: usize = 300;

/// `text` as one paragraph of at most `max` characters (the model's reason for a question must
/// not push the command it asks about off the screen): every run of whitespace,
/// line breaks included, becomes one space, and past `max` characters the rest is cut with "…".
pub fn paragraph(text: &str, max: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= max {
        return joined;
    }
    let mut cut: String = joined.chars().take(max.saturating_sub(1)).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

/// A character that has no place in a name or a command. [`sanitize`] escapes each of them, save
/// a U+FE0E, U+FE0F or U+200D where an emoji has it: only the text around it tells that.
pub fn is_unsafe(c: char) -> bool {
    // Printable ASCII and Cyrillic, nearly all of any text, leave at once.
    if matches!(c, ' '..='~' | '\u{0400}'..='\u{04FF}') {
        return false;
    }
    (c.is_control() && c != '\n' && c != '\t') || is_invisible_format(c)
}

/// Characters that reorder or hide text without being visible themselves: bidi controls and
/// marks, zero-width characters and joiners, the soft hyphen, fillers, line and paragraph
/// separators, variation selectors, the byte order mark, format controls and tag characters.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraph_joins_lines_and_caps_the_length() {
        assert_eq!(paragraph("  нужна\n\n сеть\t ", 300), "нужна сеть");
        let long = "слово ".repeat(100);
        let capped = paragraph(&long, 300);
        assert_eq!(capped.chars().count(), 300, "{capped}");
        assert!(capped.ends_with("слово…"), "{capped}");
        assert_eq!(paragraph("abc", 3), "abc");
        assert_eq!(paragraph("abcd", 3), "ab…");
        // The reason of the question about a run without the sandbox: a reason of many lines
        // and thousands of characters becomes one capped line.
        let why = format!("{}\n\n{}", "x".repeat(2000), "y\n".repeat(200));
        let line = crate::text::unsandboxed_reason(&why);
        assert!(!line.contains('\n'), "{line}");
        let (_, model) = line.split_once("причина: ").unwrap();
        assert_eq!(model.chars().count(), REASON_CHARS);
    }

    #[test]
    fn sanitize_keeps_newlines_tabs_and_plain_text() {
        assert!(matches!(sanitize("строка\n\tотступ"), Cow::Borrowed(_)));
        assert_eq!(sanitize("a\x00b\x7fc"), "a\\x00b\\x7fc");
    }

    #[test]
    fn sanitize_escapes_esc_cr_and_c1_controls() {
        assert_eq!(
            sanitize("до\x1b[31mкрасный\rконец\u{9b}"),
            "до\\x1b[31mкрасный\\x0dконец\\x9b"
        );
        assert!(is_unsafe('\x1b'));
        assert!(!is_unsafe('я'));
    }

    #[test]
    fn sanitize_escapes_bidi_controls_and_invisible_format_characters() {
        // The "Trojan Source" trick: RLO makes `rm -rf x # ok` read backwards.
        assert_eq!(
            sanitize("echo ok \u{202e}x fr- mr\u{202c}"),
            "echo ok \\x202ex fr- mr\\x202c"
        );
        assert_eq!(sanitize("a\u{2066}b\u{2069}c"), "a\\x2066b\\x2069c");
        assert_eq!(sanitize("за\u{200b}пуск"), "за\\x200bпуск");
        assert_eq!(sanitize("\u{feff}текст\u{feff}"), "\\xfeffтекст\\xfeff");
        let every: Vec<char> = ('\u{200B}'..='\u{200F}')
            .chain('\u{202A}'..='\u{202E}')
            .chain('\u{2066}'..='\u{2069}')
            .chain(['\u{061C}', '\u{FEFF}'])
            .collect();
        for c in every {
            assert!(is_unsafe(c), "U+{:04X}", u32::from(c));
            let clean = sanitize(&format!("a{c}b")).into_owned();
            assert_eq!(clean, format!("a\\x{:02x}b", u32::from(c)));
        }
        // Visible neighbours of those ranges and ordinary text stay as they are.
        for c in ['\u{2010}', '\u{2027}', '\u{2030}', '\u{2070}', 'é', '中'] {
            assert!(!is_unsafe(c), "U+{:04X}", u32::from(c));
        }
        assert!(matches!(sanitize("тире \u{2014} и ‰"), Cow::Borrowed(_)));
    }

    #[test]
    fn every_invisible_range_is_escaped_to_its_edges() {
        let ranges = [
            ('\u{00AD}', '\u{00AD}'),
            ('\u{034F}', '\u{034F}'),
            ('\u{061C}', '\u{061C}'),
            ('\u{115F}', '\u{1160}'),
            ('\u{17B4}', '\u{17B5}'),
            ('\u{180B}', '\u{180F}'),
            ('\u{200B}', '\u{200F}'),
            ('\u{2028}', '\u{202E}'),
            ('\u{2060}', '\u{206F}'),
            ('\u{3164}', '\u{3164}'),
            ('\u{FE00}', '\u{FE0F}'),
            ('\u{FEFF}', '\u{FEFF}'),
            ('\u{FFA0}', '\u{FFA0}'),
            ('\u{FFF9}', '\u{FFFB}'),
            ('\u{1BCA0}', '\u{1BCA3}'),
            ('\u{1D173}', '\u{1D17A}'),
            ('\u{E0000}', '\u{E0FFF}'),
        ];
        for c in ranges.iter().flat_map(|&(first, last)| [first, last]) {
            assert!(is_unsafe(c), "U+{:04X}", u32::from(c));
            // After a space no emoji character is in its place.
            let text = format!(" {c} ");
            assert_eq!(sanitize(&text), format!(" \\x{:02x} ", u32::from(c)));
            assert_eq!(strip(&text), "  ");
            assert!(hides(&text));
        }
        let outside = [
            '\u{00AC}',
            '\u{00AE}',
            '\u{034E}',
            '\u{0350}',
            '\u{061B}',
            '\u{061D}',
            '\u{115E}',
            '\u{1161}',
            '\u{17B3}',
            '\u{17B6}',
            '\u{180A}',
            '\u{1810}',
            '\u{200A}',
            '\u{2010}',
            '\u{2027}',
            '\u{202F}',
            '\u{205F}',
            '\u{2070}',
            '\u{3163}',
            '\u{3165}',
            '\u{FDFF}',
            '\u{FE10}',
            '\u{FEFE}',
            '\u{FF00}',
            '\u{FF9F}',
            '\u{FFA1}',
            '\u{FFF8}',
            '\u{FFFC}',
            '\u{1BC9F}',
            '\u{1BCA4}',
            '\u{1D172}',
            '\u{1D17B}',
            '\u{DFFFF}',
            '\u{E1000}',
        ];
        for c in outside {
            assert!(!is_unsafe(c), "U+{:04X}", u32::from(c));
        }
    }

    /// A heart in both looks, arrows, (c) and (r), keycaps, a family, a rainbow flag, a woman at
    /// a computer with a skin tone and a flag of a country.
    const EMOJI: &str = "\u{2764}\u{FE0F}\u{2764}\u{FE0E} \u{2194}\u{FE0F}\u{27A1}\u{FE0E} \
        \u{00A9}\u{FE0F}\u{00A9}\u{FE0E}\u{00AE}\u{FE0F} 1\u{FE0F}\u{20E3}#\u{FE0F}\u{20E3} \
        \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{1F3F3}\u{FE0F}\u{200D}\u{1F308} \
        \u{1F469}\u{1F3FD}\u{200D}\u{1F4BB} \u{1F1F7}\u{1F1FA}";

    #[test]
    fn emoji_russian_and_1c_text_stay_as_they_are() {
        let code = "Процедура ПриОткрытии(Отказ)\n\tСообщить(\"Ёлка № 1 — итог…\"); // abc ~\n";
        for text in [EMOJI, code] {
            assert!(matches!(sanitize(text), Cow::Borrowed(_)), "{text}");
            assert!(matches!(strip(text), Cow::Borrowed(_)), "{text}");
            assert!(!hides(text), "{text}");
        }
    }

    #[test]
    fn an_emoji_character_out_of_its_place_is_shown() {
        for (text, shown) in [
            ("\u{FE0F}", "\\xfe0f"),
            ("a \u{FE0F}", "a \\xfe0f"),
            ("rm -rf build\u{FE0F}", "rm -rf build\\xfe0f"),
            ("isAdmin\u{FE0F}", "isAdmin\\xfe0f"),
            ("80\u{FE0F}", "80\\xfe0f"),
            ("1\u{FE0F} #\u{FE0E} *", "1\\xfe0f #\\xfe0e *"),
            ("a\u{FE0E}b", "a\\xfe0eb"),
            ("\u{2764}\u{FE0F}\u{FE0F}", "\u{2764}\u{FE0F}\\xfe0f"),
            ("a\u{200D}b", "a\\x200db"),
            ("я\u{200D}\u{1F469}", "я\\x200d\u{1F469}"),
            ("\u{4E2D}\u{200D}\u{6587}", "\u{4E2D}\\x200d\u{6587}"),
            ("\u{0645}\u{200D}\u{0646}", "\u{0645}\\x200d\u{0646}"),
            ("\u{2014}\u{200D}", "\u{2014}\\x200d"),
            ("\u{2116}\u{200D}", "\u{2116}\\x200d"),
            ("\u{2116}\u{FE0F}", "\u{2116}\\xfe0f"),
            ("1\u{FE0F}\u{200D}", "1\\xfe0f\\x200d"),
            ("a\u{FE0F}\u{200D}", "a\\xfe0f\\x200d"),
            ("\u{200D}\u{1F469}", "\\x200d\u{1F469}"),
            (
                "\u{1F468}\u{200D}\u{200D}\u{1F469}",
                "\u{1F468}\u{200D}\\x200d\u{1F469}",
            ),
            // A flag of a region is made of tag characters.
            ("\u{1F3F4}\u{E0067}\u{E007F}", "\u{1F3F4}\\xe0067\\xe007f"),
        ] {
            assert_eq!(sanitize(text), shown);
        }
        assert_eq!(strip("do\u{E0072}\u{E006D} it\u{00AD}"), "do it");
    }

    #[test]
    fn only_an_emoji_character_takes_a_look_between_the_arrows_and_braille() {
        // The first and the last character of every part of the table.
        let edges = "\u{2194}\u{2199}\u{21A9}\u{21AA}\u{231A}\u{231B}\u{2328}\u{23CF}\
            \u{23E9}\u{23F3}\u{23F8}\u{23FA}\u{24C2}\u{25AA}\u{25AB}\u{25B6}\u{25C0}\u{25FB}\
            \u{25FE}\u{2600}\u{27BF}\u{2934}\u{2935}\u{2B05}\u{2B07}\u{2B1B}\u{2B1C}\u{2B50}\
            \u{2B55}";
        for c in edges.chars() {
            let text = format!("{c}\u{FE0F} {c}\u{FE0E} {c}\u{200D}");
            assert_eq!(sanitize(&text), text, "U+{:04X}", u32::from(c));
        }
        // Their neighbours and the edges of the blocks left out.
        let outside = "\u{2190}\u{2193}\u{219A}\u{21A8}\u{21AB}\u{2200}\u{22FF}\u{2300}\
            \u{2319}\u{231C}\u{2327}\u{2329}\u{23CE}\u{23D0}\u{23E8}\u{23F4}\u{23F7}\u{23FB}\
            \u{2400}\u{24C1}\u{24C3}\u{2500}\u{25A9}\u{25AC}\u{25B5}\u{25B7}\u{25BF}\u{25C1}\
            \u{25FA}\u{25FF}\u{27C0}\u{2800}\u{28FF}\u{2933}\u{2936}\u{2B04}\u{2B08}\u{2B1A}\
            \u{2B1D}\u{2B4F}\u{2B51}\u{2B54}\u{2B56}\u{2BFF}";
        for c in outside.chars() {
            for (after, code) in [
                ('\u{FE0F}', "fe0f"),
                ('\u{FE0E}', "fe0e"),
                ('\u{200D}', "200d"),
            ] {
                let text = format!("{c}{after}");
                assert_eq!(sanitize(&text), format!("{c}\\x{code}"));
            }
        }
        assert_eq!(
            sanitize("\u{250C}\u{2500}\u{FE0E}\u{2500}\u{200D}\u{2500}\u{FE0F}\u{2510}"),
            "\u{250C}\u{2500}\\xfe0e\u{2500}\\x200d\u{2500}\\xfe0f\u{2510}"
        );
    }

    /// What the screen gets of a text that comes in `pieces`.
    fn streamed(pieces: &[&str]) -> String {
        let mut before = String::new();
        let mut shown = String::new();
        for piece in pieces {
            shown.push_str(&sanitize_piece(&before, piece));
            before.push_str(piece);
        }
        shown
    }

    #[test]
    fn a_text_in_pieces_reads_like_the_whole_one() {
        let text = format!("{EMOJI} a\u{200D}\u{FE0F} \u{1F468}\u{200D}\u{200D} b\u{FE0F}");
        let whole = sanitize(&text).into_owned();
        let cuts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
        for &first in &cuts {
            for &second in cuts.iter().filter(|&&second| second >= first) {
                let pieces = [&text[..first], &text[first..second], &text[second..]];
                assert_eq!(streamed(&pieces), whole, "cut at {first} and {second}");
            }
        }
    }

    /// Only the end of a piece waits for the box of a keycap: there U+FE0F passes after a digit.
    #[test]
    fn the_end_of_a_piece_may_be_half_a_keycap() {
        assert_eq!(streamed(&["80\u{FE0F}", " ok"]), "80\u{FE0F} ok");
        assert_eq!(streamed(&["80", "\u{FE0F}"]), "80\u{FE0F}");
        assert_eq!(streamed(&["80\u{FE0F} ok"]), "80\\xfe0f ok");
        assert_eq!(streamed(&["80\u{FE0E}"]), "80\\xfe0e");
        assert_eq!(streamed(&["build\u{FE0F}"]), "build\\xfe0f");
        assert_eq!(streamed(&["80\u{FE0F}", "\u{200D}"]), "80\u{FE0F}\\x200d");
    }

    #[test]
    fn offsets_follow_the_escapes() {
        let text = "\u{1F468}\u{200D}\u{1F469} a\u{00AD}b\u{FE0F}c";
        let clean = sanitize(text).into_owned();
        for needle in ["\u{1F469}", "b", "c"] {
            let at = text.find(needle).unwrap();
            assert_eq!(sanitized_offset(text, at), clean.find(needle));
        }
        assert_eq!(sanitized_offset(text, text.len()), Some(clean.len()));
        assert_eq!(sanitized_offset(text, 1), None);
    }
}
