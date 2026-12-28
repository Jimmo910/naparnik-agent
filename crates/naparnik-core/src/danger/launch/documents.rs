//! Separate here-document data from the commands around it.

use super::super::{Parser, ends_word};
use super::{SHELLS, Word, in_arguments, launches, normalize, parse, program};

/// Parse the command lines with ordinary input redirections. Check executable
/// bodies separately, including expansions in unquoted text.
pub(super) fn check(line: &str, depth: usize) -> Option<bool> {
    let mut lines = line.split_inclusive('\n');
    let mut commands = String::new();
    while let Some(header) = lines.next() {
        if !header.contains("<<") {
            commands.push_str(header);
            continue;
        }
        let mut chars: Vec<_> = header.chars().collect();
        let (at, delimiter, tabs, quoted) = document(&chars, depth)?;
        chars[at] = ' ';
        if tabs {
            chars[at + 2] = ' ';
        }
        let header: String = chars.into_iter().collect();
        let script = parse(&header, depth).ok()?;
        let programs = script
            .pipelines
            .iter()
            .flatten()
            .filter_map(|cmd| program(&cmd.words).map(|(exe, _)| normalize(&exe.raw)));
        commands.push_str(&header);
        let mut body = String::new();
        loop {
            let line = lines.next()?;
            let text = if tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if text.trim_end_matches(['\r', '\n']) == delimiter {
                break;
            }
            body.push_str(text);
        }
        if !quoted && expansions(&body, depth)? {
            return Some(true);
        }
        for name in programs {
            let runs = match name.as_str() {
                "cat" | "tee" | "wc" | "grep" | "cd" => false,
                shell if SHELLS.contains(&shell) => super::check(&body, depth + 1),
                _ => in_arguments(&body),
            };
            if runs {
                return Some(true);
            }
        }
    }
    Some(launches(&parse(&commands, depth).ok()?))
}

fn expansions(body: &str, depth: usize) -> Option<bool> {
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
    Some(word.subs.iter().any(launches))
}

fn document(chars: &[char], depth: usize) -> Option<(usize, String, bool, bool)> {
    let mut parser = Parser { chars, pos: 0 };
    while let Some(c) = parser.peek() {
        if c == '<' && parser.peek_at(1) == Some('<') {
            let at = parser.pos;
            let tabs = parser.peek_at(2) == Some('-');
            parser.pos += if tabs { 3 } else { 2 };
            while matches!(parser.peek(), Some(' ' | '\t')) {
                parser.pos += 1;
            }
            let start = parser.pos;
            let delimiter = parser.word(depth).ok()?.text;
            let quoted = parser.pos - start > delimiter.chars().count();
            return (!delimiter.is_empty()).then_some((at, delimiter, tabs, quoted));
        }
        if c == '#' {
            break;
        }
        if ends_word(c) {
            parser.pos += 1;
        } else {
            parser.word(depth).ok()?;
        }
    }
    None
}
