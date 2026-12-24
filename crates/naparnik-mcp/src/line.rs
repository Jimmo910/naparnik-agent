//! What a server writes about itself or says about a failure, as it goes to the screen or to the model:
//! one short line that cannot pass for lines of the program.

use naparnik_core::display::sanitize;

/// Longest error text of a server, in characters.
pub(crate) const MAX_SAID_CHARS: usize = 500;

/// `text` of a server on one line without control characters, at most `max` characters long; the last
/// one is `…` when it was cut.
pub(crate) fn line(text: &str, max: usize) -> String {
    // No more words than characters fit, whatever the server sent.
    let words: Vec<&str> = text.split_whitespace().take(max + 1).collect();
    let start: String = words.join(" ").chars().take(max + 1).collect();
    let safe = sanitize(&start);
    if safe.chars().count() <= max {
        return safe.into_owned();
    }
    let mut cut: String = safe.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_of_a_server_is_one_short_safe_line() {
        assert_eq!(line(" a\n b\u{2028}\r\n c\x1b[2J ", 200), "a b c\\x1b[2J");
        assert_eq!(line(&"x".repeat(300), 10), "xxxxxxxxx…");
        assert_eq!(line(&"x ".repeat(100_000), 10), "x x x x x…");
        assert_eq!(line(&"\x07".repeat(300), 10).chars().count(), 10);
        assert_eq!(line("exactly 10", 10), "exactly 10");
    }
}
