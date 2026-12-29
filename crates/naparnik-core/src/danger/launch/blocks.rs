//! Commands inside script blocks.

use super::{Bindings, MAX_DEPTH, Word, check, invokes};

/// The shell parser has already separated commands, including the first
/// statement of a block that continues after a semicolon or pipe.
pub(super) fn in_words(mut words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    if depth >= MAX_DEPTH || super::native::property_comparison(words) {
        return false;
    }
    while let Some(start) = words
        .iter()
        .position(|w| w.source.starts_with('{') && w.source != "{}")
    {
        let block = &words[start..];
        let end = block
            .iter()
            .position(|w| w.source.ends_with('}'))
            .map_or(block.len(), |i| i + 1);
        if first_statement(&block[..end], depth, bindings) {
            return true;
        }
        words = &block[end..];
    }
    false
}

fn first_statement(words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let mut statement = Vec::new();
    for (i, word) in words.iter().enumerate() {
        let open = i == 0;
        let close = word.source.ends_with('}');
        let trim = |s: &str| {
            let s = if open {
                s.strip_prefix('{').unwrap_or(s)
            } else {
                s
            };
            if close {
                s.strip_suffix('}').unwrap_or(s)
            } else {
                s
            }
            .to_owned()
        };
        let source = trim(&word.source);
        if !source.is_empty() {
            // A quoted expression produces a value. The call operator starts
            // a separate command in the outer parser.
            if statement.is_empty() && source.starts_with(['\'', '"']) {
                return false;
            }
            statement.push(Word {
                source,
                redirect_argument: word.redirect_argument,
                text: trim(&word.text),
                raw: trim(&word.raw),
                ..Word::default()
            });
        }
    }
    invokes(&statement, depth + 1, bindings)
}

/// Function declarations and parenthesized conditions have a separate header.
pub(super) fn in_line(line: &str, depth: usize, bindings: &Bindings<'_>) -> bool {
    let Some((before, rest)) = line.split_once('{') else {
        return false;
    };
    let Some((body, _)) = rest.rsplit_once('}') else {
        return false;
    };
    let (prefix, header) = before.rsplit_once([';', '\n']).unwrap_or(("", before));
    header.trim_end().ends_with(')') && check(&format!("{prefix}; {body}"), depth + 1, bindings)
}
