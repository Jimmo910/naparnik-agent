//! Text for the clipboard and for a file: as it was written, without what a terminal would obey.
//! Copied text may be pasted into a terminal, and there a control sequence does something.
//! Invisible characters stay, so that copied code is the code the model wrote; they are reported.

use std::ops::RangeInclusive;

use super::hidden;

/// What [`as_written`] made of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsWritten {
    /// The text without control sequences and control characters other than `\n` and `\t`; a lone
    /// CR is `\n` in it.
    pub text: String,
    /// The first character of each control sequence or lone control character taken out.
    pub removed: Vec<char>,
    /// The characters left in `text` that [`super::sanitize`] shows as codes.
    pub invisible: Vec<char>,
}

/// `text` without terminal control sequences and control characters other than `\n` and `\t`.
/// A sequence that is not complete loses only its control character: the rest is ordinary text.
/// A CR without an LF after it becomes `\n`: taken out, it would join two lines of code.
pub fn as_written(text: &str) -> AsWritten {
    let mut clean = String::with_capacity(text.len());
    let mut removed = Vec::new();
    let mut rest = text;
    while let Some((at, control)) = rest.char_indices().find(|&(_, c)| is_control(c)) {
        clean.push_str(&rest[..at]);
        removed.push(control);
        let tail = &rest[at..];
        if control == '\r' && !tail.starts_with("\r\n") {
            clean.push('\n');
        }
        rest = &tail[sequence_len(tail, control)..];
    }
    clean.push_str(rest);
    let invisible = hidden(&clean).map(|(_, c)| c).collect();
    AsWritten {
        text: clean,
        removed,
        invisible,
    }
}

fn is_control(c: char) -> bool {
    c.is_control() && c != '\n' && c != '\t'
}

/// How many bytes of `tail`, which starts with the control character `first`, go: the whole
/// sequence it begins, or the character alone.
fn sequence_len(tail: &str, first: char) -> usize {
    let whole = match first {
        '\x1b' => escape_len(tail),
        '\u{9b}' => csi_len(tail),
        '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => string_len(tail),
        _ => None,
    };
    whole.unwrap_or_else(|| first.len_utf8())
}

/// A sequence that starts with ESC.
fn escape_len(tail: &str) -> Option<usize> {
    match tail.as_bytes().get(1)? {
        b'[' => csi_len(tail),
        b']' | b'P' | b'X' | b'^' | b'_' => string_len(tail),
        // A space is not taken for a part of it: the words after a lone ESC stay.
        _ => final_after(tail.as_bytes(), 1, b'!'..=b'/', b'0'..=b'~'),
    }
}

/// CSI, after its two bytes (ESC `[` or U+009B): parameters, intermediates and the final byte.
fn csi_len(tail: &str) -> Option<usize> {
    let bytes = tail.as_bytes();
    let parameters = bytes.get(2..)?.iter();
    let from = 2 + parameters
        .take_while(|&byte| (b'0'..=b'?').contains(byte))
        .count();
    final_after(bytes, from, b' '..=b'/', b'@'..=b'~')
}

/// The end of a sequence: intermediates from the byte `from` on and the final byte after them.
fn final_after(
    bytes: &[u8],
    from: usize,
    between: RangeInclusive<u8>,
    last: RangeInclusive<u8>,
) -> Option<usize> {
    let rest = bytes.get(from..)?;
    let at = rest.iter().position(|byte| !between.contains(byte))?;
    last.contains(rest.get(at)?).then_some(from + at + 1)
}

/// OSC, DCS and the other strings, after their two bytes: up to BEL or ST on the same line.
fn string_len(tail: &str) -> Option<usize> {
    let body = tail.get(2..)?;
    let at = body.find(char::is_control)?;
    let end = &body[at..];
    let close = ["\x07", "\u{9c}", "\x1b\\"]
        .into_iter()
        .find(|close| end.starts_with(close))?;
    Some(2 + at + close.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_characters_stay_and_are_reported() {
        let code = "Сооб\u{ad}щить(\"a\u{200b}b\u{202e}\");\n\tВозврат;\n";
        let written = as_written(code);
        assert_eq!(written.text, code);
        assert!(written.removed.is_empty());
        assert_eq!(written.invisible, ['\u{ad}', '\u{200b}', '\u{202e}']);
    }

    #[test]
    fn russian_1c_code_and_emoji_have_nothing_to_report() {
        let code = "Процедура ПриОткрытии(Отказ)\n\tСообщить(\"Ёлка № 1 — итог…\");\n\
            // \u{2764}\u{FE0F} \u{1F468}\u{200D}\u{1F469} 1\u{FE0F}\u{20E3}\n";
        let written = as_written(code);
        assert_eq!(written.text, code);
        assert!(written.removed.is_empty());
        assert!(written.invisible.is_empty());
    }

    #[test]
    fn control_sequences_go_whole() {
        for (text, clean, first) in [
            ("a\x1b[31mb", "ab", '\x1b'),
            ("a\x1b[?25;1 qb", "ab", '\x1b'),
            ("a\u{9b}2Jb", "ab", '\u{9b}'),
            ("a\x1b]0;имя\x07b", "ab", '\x1b'),
            ("a\x1b]52;c;cm0=\x1b\\b", "ab", '\x1b'),
            ("a\x1bPq#0\u{9c}b", "ab", '\x1b'),
            ("a\u{9d}0;t\x07b", "ab", '\u{9d}'),
            ("a\x1b(Bb", "ab", '\x1b'),
            ("a\x1bcb", "ab", '\x1b'),
        ] {
            let written = as_written(text);
            assert_eq!(written.text, clean, "{text:?}");
            assert_eq!(written.removed, [first], "{text:?}");
        }
    }

    #[test]
    fn a_broken_sequence_loses_only_its_control_character() {
        for (text, clean) in [
            ("a\x1b", "a"),
            ("\x1b текст", " текст"),
            ("\x1bя", "я"),
            ("\x1b[", "["),
            ("\x1b[31\nm", "[31\nm"),
            ("\x1b]0;t\nx\x07", "]0;t\nx"),
            ("\u{9b}я", "я"),
        ] {
            assert_eq!(as_written(text).text, clean, "{text:?}");
        }
    }

    #[test]
    fn lone_control_characters_go_and_line_breaks_and_tabs_stay() {
        let written = as_written("a\rb\x07c\x7fd\x00e\u{85}f\n\tg");
        assert_eq!(written.text, "a\nbcdef\n\tg");
        assert_eq!(written.removed, ['\r', '\x07', '\x7f', '\x00', '\u{85}']);
        assert!(written.invisible.is_empty());
    }

    #[test]
    fn a_lone_cr_ends_its_line_and_crlf_is_one_break() {
        let written = as_written("// всё\rУдалить();\r\nВозврат;\r\r\n\r");
        assert_eq!(written.text, "// всё\nУдалить();\nВозврат;\n\n\n");
        assert_eq!(written.removed, ['\r'; 5]);
    }
}
