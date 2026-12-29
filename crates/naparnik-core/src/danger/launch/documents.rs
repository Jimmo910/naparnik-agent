//! Read one complete here-document together with the surrounding commands.

use super::super::{Command, Parser};
use super::{Bindings, SHELLS, Word, launches, parse, scan};

pub(super) fn check(line: &str, depth: usize, inherited: &Bindings<'_>) -> Option<bool> {
    let chars: Vec<_> = line.chars().collect();
    let mut parser = Parser {
        chars: &chars,
        pos: 0,
    };
    // The script parser stops at the first document, respecting quotes and comments.
    parser.script(depth, false).err()?;
    let before: String = chars[..parser.pos].iter().collect();
    let rest: String = chars[parser.pos..].iter().collect();
    let (marker, content) = rest.strip_prefix("<<")?.split_once('\n')?;
    let (prefix, header) = split_header(&before);
    if prefix.trim_end().ends_with(['|', '\\']) || header.trim_end().ends_with(['|', '&', '\\']) {
        return None;
    }
    let prefix = parse(prefix, depth).ok()?;
    let header = parse(header, depth).ok()?;
    let [pipeline] = header.pipelines.as_slice() else {
        return None;
    };
    let [command] = pipeline.as_slice() else {
        return None;
    };
    let name = simple(command)?;
    let (body, after, quoted) = body(marker, content)?;
    let suffix = parse(after, depth).ok()?;
    let mut bindings = inherited.clone();
    if scan(&prefix, &mut bindings, true) || launches(&header, &bindings) {
        return Some(true);
    }
    if !quoted && expansions(&body, depth, &bindings)? {
        return Some(true);
    }
    if SHELLS.contains(&name) && super::check(&body, depth + 1, &bindings) {
        return Some(true);
    }
    if launches(&suffix, &bindings) {
        return Some(true);
    }
    (!cfg!(windows) && data_only(&before, after)).then_some(false)
}

fn split_header(before: &str) -> (&str, &str) {
    let start = before.rfind(['\n', ';']).map_or(0, |i| i + 1);
    let (prefix, header) = before.split_at(start);
    if let Some((dir, _)) = header.split_once("&&")
        && dir.trim_start().starts_with("cd ")
    {
        return before.split_at(start + dir.len() + 2);
    }
    (prefix, header)
}

fn simple(command: &Command) -> Option<&str> {
    if !command.nested.is_empty()
        || !command.here_strings.is_empty()
        || command.words.iter().any(|w| !w.subs.is_empty())
    {
        return None;
    }
    Some(&command.words.first()?.raw)
}

/// The optional Git command stages the same plain file in the current directory.
fn data_only(before: &str, after: &str) -> bool {
    if before.contains(|c: char| c.is_whitespace() && !matches!(c, ' ' | '\t')) {
        return false;
    }
    let after = after.trim_matches([' ', '\t', '\n']);
    let words: Vec<_> = before.split_ascii_whitespace().collect();
    let file = match words.as_slice() {
        ["cat" | "tee"] => return after.is_empty(),
        ["cat", ">" | ">>", file] | ["tee", file] => *file,
        _ => return false,
    };
    !file.starts_with(['-', '.'])
        && !file.to_ascii_lowercase().contains(".git")
        && file
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
        && (after.is_empty() || after.strip_prefix("git add ") == Some(file))
}

fn body<'a>(marker: &str, content: &'a str) -> Option<(String, &'a str, bool)> {
    let tabs = marker.starts_with('-');
    let marker = marker
        .strip_prefix('-')
        .unwrap_or(marker)
        .trim_matches([' ', '\t']);
    let delimiter = marker
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| marker.strip_prefix('"')?.strip_suffix('"'))
        .unwrap_or(marker);
    if delimiter.is_empty()
        || !delimiter
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let quoted = delimiter != marker;
    let mut body = String::new();
    let mut rest = content;
    while !rest.is_empty() {
        let (line, next) = rest.split_once('\n').unwrap_or((rest, ""));
        let text = if tabs {
            line.trim_start_matches('\t')
        } else {
            line
        };
        if text == delimiter {
            return Some((body, next, quoted));
        }
        if (!quoted && text.ends_with('\\')) || text.ends_with('\r') {
            return None;
        }
        body.push_str(text);
        body.push('\n');
        rest = next;
    }
    None
}

fn expansions(body: &str, depth: usize, bindings: &Bindings<'_>) -> Option<bool> {
    let chars: Vec<_> = body.chars().collect();
    let mut parser = Parser {
        chars: &chars,
        pos: 0,
    };
    let mut word = Word::default();
    while let Some(c) = parser.peek() {
        match c {
            '\\' => parser.pos += 2,
            '$' if parser.peek_at(1) == Some('(') => parser.substitution(&mut word, depth).ok()?,
            '`' => parser.backticks(&mut word, depth).ok()?,
            _ => parser.pos += 1,
        }
    }
    for script in &word.subs {
        if launches(script, bindings) {
            return Some(true);
        }
        if !matches!(script.pipelines.as_slice(), [pipe] if matches!(pipe.as_slice(),
            [cmd] if matches!(simple(cmd), Some("date" | "pwd")) && cmd.words.len() == 1
        )) {
            return None;
        }
    }
    Some(false)
}
