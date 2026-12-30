//! Command strings for cmd and PowerShell.

use super::{Bindings, Script, Word, check, is_naparnik, normalize};

pub(super) fn script(name: &str, words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let line = match words {
        [command] => command.raw.clone(),
        _ => super::spelling(words),
    };
    let resolved = bindings.resolve(&line);
    if name == "cmd" {
        return check(cmd_program(resolved), depth + 1, &bindings.for_shell(false));
    }
    if check(resolved, depth + 1, bindings) {
        return true;
    }
    if !bindings.check_powershell() {
        return false;
    }
    let powershell = bindings.for_shell(true);
    check(powershell.resolve(&line), depth + 1, &powershell)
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
            return source.starts_with('-')
                || source.ends_with('\\')
                || !source
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-._/\\:~$".contains(c));
        }
    };
    !chars.any(|c| quotes.contains(c)) || !chars.as_str().is_empty()
}

/// Keep the whole script together so each command sees earlier bindings.
/// A space before each separator preserves its role in the shell parser.
pub(super) fn separator_command(line: &str, depth: usize, bindings: &Bindings<'_>) -> bool {
    let mut separated = String::new();
    let mut start = 0;
    let mut quote = None;
    let mut backslash = false;
    for (at, c) in line.char_indices() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
        } else if quote.is_none() && backslash && separator(c) {
            let tail = line[at + 1..].trim_start_matches([' ', '\t', '&', '\r', '\n']);
            if tail
                .split([';', '|', '&', '\r', '\n', '(', ')'])
                .next()
                .is_some_and(program_head)
            {
                return true;
            }
            separated.push_str(&line[start..at - 1]);
            separated.push(' ');
            start = at;
        }
        backslash = c == '\\';
    }
    if start == 0 {
        return false;
    }
    separated.push_str(&line[start..]);
    let written = depth == 0 && super::literal::naparnik_launch(&separated);
    super::inspect(&separated, depth, bindings, written)
}

fn separator(c: char) -> bool {
    matches!(c, ';' | '|' | '&' | '(' | '\r' | '\n')
}

/// In PowerShell a path separator can precede a quote or subexpression.
/// The enclosing string resumes at the matching parenthesis.
fn quoted_line(line: &str) -> Option<String> {
    if !line.contains('\\') || (!line.contains('"') && !line.contains("$(")) {
        return None;
    }
    let mut text = String::with_capacity(line.len());
    let mut quote = None;
    let mut enclosing = Vec::new();
    let mut quoted_change = false;
    for (at, c) in line.char_indices() {
        let boundary = quote != Some('\'') && (c == '"' || line[at..].starts_with("$("));
        let operator = quote.is_none() && separator(c);
        if text.ends_with('\\') && (boundary || operator) {
            text.pop();
            if operator {
                text.push(' ');
            }
            quoted_change |= boundary || !enclosing.is_empty();
        }
        match (quote, c) {
            (Some('"'), '(') if text.ends_with('$') => enclosing.push(quote.take()),
            (None, '(') => enclosing.push(None),
            (None, ')') => quote = enclosing.pop().flatten(),
            (None, '"' | '\'') => quote = Some(c),
            (Some(active), _) if active == c => quote = None,
            _ => {}
        }
        text.push(c);
    }
    quoted_change.then_some(text)
}

/// Check the PowerShell reading of the line, including conditional blocks.
pub(super) fn quoted_command(line: &str, depth: usize, bindings: &Bindings<'_>) -> bool {
    let Some(text) = quoted_line(line) else {
        return false;
    };
    let Ok(script) = super::parse(&text, depth) else {
        return super::blocks::in_line(&text, depth, bindings)
            || (depth == 0
                && bindings.check_powershell()
                && super::blocks::in_line(&text, depth, &bindings.for_shell(true)));
    };
    let written = depth == 0 && super::literal::naparnik_launch(&text);
    super::parsed(&text, &script, bindings, written)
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
