//! Command strings for cmd and PowerShell.

use super::{Bindings, Script, Word, check, is_naparnik, normalize};

pub(super) fn script(name: &str, words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let line = match words {
        [command] => command.raw.clone(),
        _ => super::spelling(words),
    };
    let line = bindings.resolve(&line);
    let line = if name == "cmd" {
        cmd_program(line)
    } else {
        line
    };
    check(line, depth + 1, bindings)
}

fn cmd_program(line: &str) -> &str {
    line.trim_start()
        .trim_start_matches(['@', '^'])
        .trim_start()
}

/// Parenthesized commands following /c or /k form a single command group.
pub(super) fn cmd_group(line: &str, depth: usize, bindings: &Bindings<'_>) -> bool {
    let Some((program, rest)) = line.trim().split_once(char::is_whitespace) else {
        return false;
    };
    let Some((flag, body)) = rest.trim_start().split_once(char::is_whitespace) else {
        return false;
    };
    normalize(program) == "cmd"
        && matches!(flag.to_ascii_lowercase().as_str(), "/c" | "/k")
        && body
            .trim()
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .is_some_and(|group| check(cmd_program(group), depth + 1, bindings))
}

/// A stream merge ends at 1. A quoted file name ends at its closing
/// quote. Adjacent text starts another argument in PowerShell.
pub(super) fn redirect_argument(merge: bool, source: &str) -> bool {
    if merge {
        return source.starts_with('1') && source.len() > 1;
    }
    let mut chars = source.chars();
    let quotes = match chars.next() {
        Some('\'' | '‘' | '’' | '‚' | '‛') => "'‘’‚‛",
        Some('"' | '“' | '”' | '„') => "\"“”„",
        _ => return source.contains([' ', '\t']),
    };
    chars.any(|c| quotes.contains(c)) && !chars.as_str().is_empty()
}

fn identifier(word: &Word, prefix: &str) -> bool {
    word.source.strip_prefix(prefix).is_some_and(|name| {
        !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    })
}

/// A variable used as a value in a PowerShell assignment.
/// Bindings and substitutions have already been processed.
pub(super) fn value_assignment(words: &[Word]) -> bool {
    let [target, equals, value, tail @ ..] = words else {
        return false;
    };
    identifier(target, "$")
        && equals.source == "="
        && identifier(value, "$")
        && literal_suffix(tail)
}

pub(super) fn property_comparison(words: &[Word]) -> bool {
    let [filter, open, value, op, property, close] = words else {
        return false;
    };
    filter.source.eq_ignore_ascii_case("Where-Object")
        && open.source == "{"
        && identifier(value, "$")
        && op.source.eq_ignore_ascii_case("-eq")
        && identifier(property, "$_.")
        && close.source == "}"
}

fn literal_suffix(tail: &[Word]) -> bool {
    let [op, word] = tail else {
        return tail.is_empty();
    };
    op.source == "+"
        && word
            .source
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .is_some_and(|s| {
                s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
            })
}

/// A single-quoted message is literal, including any double quotes.
fn literal_text(line: &str) -> bool {
    let Some((prefix, text)) = line.trim_end().split_once('\'') else {
        return false;
    };
    matches!(
        prefix.trim_end_matches([' ', '\t']),
        "echo" | "git commit -m"
    ) && prefix.ends_with([' ', '\t'])
        && text
            .strip_suffix('\'')
            .is_some_and(|s| !s.contains(['\'', '‘', '’', '‚', '‛']))
}

/// PowerShell can end a quoted word at a backslash followed by a quote,
/// or at a typographic quote. Examine the command head at that boundary.
pub(super) fn windows_command(line: &str, script: &Script) -> bool {
    cfg!(windows)
        && !literal_text(line)
        && (line.split("\\\n").skip(1).any(program_head)
            || script
                .pipelines
                .iter()
                .flatten()
                .flat_map(|c| &c.words)
                .any(|word| {
                    let source = &word.source;
                    (source.contains("\\\"") || source.contains(['‘', '’', '“', '”']))
                        && source
                            .split([';', '|', '&', '\n', '\r', '('])
                            .skip(1)
                            .any(program_head)
                }))
}

fn program_head(part: &str) -> bool {
    let part = part.trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '{' | '&' | '"' | '\'' | '‘' | '’' | '“' | '”')
    });
    let mut words = part
        .split_whitespace()
        .map(|w| w.trim_end_matches(['}', '"', '\'', '‘', '’', '“', '”']));
    words
        .next()
        .is_some_and(|name| is_naparnik(&normalize(name)))
        && !super::data::information(&words.collect::<Vec<_>>())
}
