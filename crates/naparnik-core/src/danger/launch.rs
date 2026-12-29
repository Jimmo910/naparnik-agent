//! One-time approvals for launching Naparnik from a command.

use super::{
    Env, MAX_DEPTH, SHELLS, Script, Word, after, command_args, is_assignment, normalize, parse,
    program, shell_script, texts,
};

mod bindings;
mod data;
mod documents;
mod inputs;
mod literal;
mod wrappers;

use bindings::Bindings;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Redirect {
    Here,
    Read,
    Write,
}

impl Redirect {
    pub(super) fn kind(first: char, next: Option<char>) -> Self {
        match (first, next) {
            ('<', Some('<')) => Self::Here,
            ('<', _) => Self::Read,
            _ => Self::Write,
        }
    }
}

/// `env [-i] [-u NAME] [NAME=value…] [-S "command line"] command…`.
pub(super) fn env_args(args: &[Word]) -> Env<'_> {
    let mut i = 0;
    while let Some(word) = args.get(i) {
        let arg = word.text.as_str();
        match arg {
            "--" => {
                i += 1;
                break;
            }
            "-u" | "--unset" | "-C" | "--chdir" => i += 2,
            "-S" | "--split-string" => return Env::Split(args.get(i + 1)),
            _ if arg.starts_with('-') || is_assignment(arg) => i += 1,
            _ => break,
        }
    }
    Env::Words(super::after(args, i))
}

/// Whether a command launches Naparnik in a mode that requires confirmation.
pub fn naparnik_launch(line: &str) -> bool {
    check(line, 0, &Bindings::default())
}

fn check(line: &str, depth: usize, bindings: &Bindings<'_>) -> bool {
    match parse(line, depth) {
        Ok(script) => {
            (literal::asks(&script) && !data::only(line, &script))
                || wrappers::windows_command(line)
                || launches(&script, bindings)
        }
        Err(_) => {
            if depth <= MAX_DEPTH
                && line.contains("<<")
                && let Some(answer) = documents::check(line, depth, bindings)
            {
                return answer;
            }
            in_arguments(line)
        }
    }
}

fn launches(script: &Script, inherited: &Bindings<'_>) -> bool {
    scan(script, &mut inherited.clone())
}

fn scan<'a>(script: &'a Script, bindings: &mut Bindings<'a>) -> bool {
    let mut inputs = inputs::Inputs::default();
    for pipeline in &script.pipelines {
        inputs.start_pipeline();
        for command in pipeline {
            let subs = command.words.iter().flat_map(|w| &w.subs);
            if command
                .nested
                .iter()
                .chain(subs)
                .any(|s| launches(s, bindings))
            {
                return true;
            }
            let words = bindings.bind(&command.words);
            if invokes(words, script.depth, bindings)
                || inputs.consumed(command, words, bindings, script.depth)
            {
                return true;
            }
        }
    }
    false
}

fn direct(exe: &Word, name: &str, text: &str, bindings: &Bindings<'_>) -> bool {
    is_naparnik(name)
        || is_naparnik(text)
        || is_naparnik(&normalize(&exe.raw))
        || bindings
            .embedded_program(&exe.raw)
            .is_some_and(|s| is_naparnik(&normalize(&s)))
}

fn command_options(args: &[Word]) -> bool {
    args.iter()
        .take_while(|w| w.text.starts_with('-'))
        .all(|w| w.text == "--" || w.text[1..].chars().all(|c| matches!(c, 'p' | 'v' | 'V')))
}

fn invokes(words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    invocation(words, depth, bindings, false)
        || (bindings.has_aliases() && invocation(words, depth, bindings, true))
}

fn invocation(mut words: &[Word], depth: usize, bindings: &Bindings<'_>, aliases: bool) -> bool {
    while let Some((exe, args)) = program(words) {
        let raw = if aliases {
            bindings.program(&exe.raw)
        } else {
            bindings.resolve(&exe.raw)
        };
        let name = normalize(raw);
        let text = normalize(&exe.text);
        if direct(exe, &name, &text, bindings) {
            return needs_approval(args.iter().map(|w| w.raw.as_str()));
        }
        if raw != exe.raw && raw.contains(char::is_whitespace) {
            let expanded = format!("{raw} {}", joined(args));
            return check(&expanded, depth + 1, bindings);
        }
        if let Some((_, value)) = exe.raw.strip_prefix('$').and_then(|s| s.split_once('=')) {
            if is_naparnik(&normalize(value)) {
                return needs_approval(args.iter().map(|w| w.raw.as_str()));
            }
            let expanded = format!("{value} {}", joined(args));
            return check(&expanded, depth + 1, bindings);
        }
        if raw.starts_with('{') && in_arguments(raw) {
            return true;
        }
        let name = if raw == exe.raw && raw.contains('\\') && !super::is_known(&name) {
            &text
        } else {
            &name
        };
        words = match name.as_str() {
            "env" => match wrappers::environment(args) {
                Ok(rest) => rest,
                Err(line) => return check(&line, depth + 1, bindings),
            },
            "command" if command_options(args) => match command_args(args) {
                Some(rest) => rest,
                None => return false,
            },
            "find" => return find_commands(args, depth, bindings),
            _ if SHELLS.contains(&name.as_str()) => return shell(args, depth, bindings),
            _ => match wrappers::command(name, args) {
                Some(rest) if !rest.is_empty() => rest,
                _ => {
                    return wrappers::script(name, args, depth, bindings)
                        .unwrap_or_else(|| wrappers::argument_launch(name, args, bindings));
                }
            },
        };
    }
    false
}

fn shell(args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let values = texts(args);
    let Some(line) = shell_script(&values) else {
        return false;
    };
    let index = values.iter().position(|s| *s == line).unwrap_or(0);
    let mut inner = bindings.clone();
    inner.positional(after(args, index + 1));
    check(inner.resolve(line), depth + 1, &inner)
}

fn find_commands(mut args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    while let Some(i) = args
        .iter()
        .position(|w| matches!(w.text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
    {
        let rest = &args[i + 1..];
        let end = rest
            .iter()
            .enumerate()
            .position(|(i, w)| {
                w.text == ";" || (w.text == "+" && i > 0 && rest[i - 1].text == "{}")
            })
            .unwrap_or(rest.len());
        if depth >= MAX_DEPTH {
            return launch_args(rest, bindings);
        }
        if invokes(&rest[..end], depth + 1, bindings) {
            return true;
        }
        args = after(rest, end + 1);
    }
    false
}

fn launch_args(args: &[Word], bindings: &Bindings<'_>) -> bool {
    in_arguments(&joined(args))
        || args.iter().any(|word| {
            let resolved = bindings.program(&word.raw);
            (word.raw != word.text && in_arguments(&word.text))
                || (word.raw != resolved && in_arguments(resolved))
        })
}

fn joined(args: &[Word]) -> String {
    args.iter()
        .map(|w| w.raw.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_naparnik(name: &str) -> bool {
    matches!(
        name,
        "naparnik" | "naparnik.cmd" | "naparnik.bat" | "naparnik.ps1"
    )
}

fn needs_approval<'a>(mut args: impl Iterator<Item = &'a str>) -> bool {
    !matches!(
        (args.next(), args.next(), args.next()),
        (
            Some("--version" | "-V" | "--help" | "-h" | "doctor" | "help"),
            None,
            None
        ) | (Some("doctor"), Some("--offline"), None)
            | (Some("exec"), Some("--help" | "-h"), None)
    )
}

fn in_arguments(line: &str) -> bool {
    line.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '\\')))
        .any(|word| !word.is_empty() && is_naparnik(&normalize(word)))
}

#[cfg(test)]
mod tests;
