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

/// PowerShell keeps a stream number, a plain path or one quoted name
/// together as the redirection target.
pub(super) fn redirect_argument(merge: bool, source: &str) -> bool {
    if merge {
        return source != "1";
    }
    let mut chars = source.chars();
    let quotes = match chars.next() {
        Some('\'' | '‘' | '’' | '‚' | '‛') => "'‘’‚‛",
        Some('"' | '“' | '”' | '„') => "\"“”„",
        _ => {
            return source.ends_with('\\')
                || !source
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-._/\\:~$".contains(c));
        }
    };
    !chars.any(|c| quotes.contains(c)) || !chars.as_str().is_empty()
}

/// A path may end in a backslash just before a PowerShell separator.
pub(super) fn separator_command(line: &str) -> bool {
    let mut quote = None;
    let mut backslash = false;
    for (at, c) in line.char_indices() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if quote.is_none() && backslash && matches!(c, ';' | '|' | '&' | '(' | '\r' | '\n') {
            let tail = line[at + 1..].trim_start_matches([' ', '\t', '&', '\r', '\n']);
            if tail
                .split([';', '|', '&', '\r', '\n', '(', ')'])
                .next()
                .is_some_and(program_head)
            {
                return true;
            }
        }
        backslash = c == '\\';
    }
    false
}

/// PowerShell can end a quoted word at a backslash followed by a quote,
/// or at a typographic quote. Examine the command head at that boundary.
pub(super) fn windows_command(line: &str, script: &Script) -> bool {
    cfg!(windows)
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
