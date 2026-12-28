//! One-time approvals for launching Naparnik from a command.

use std::collections::HashMap;

use super::{
    Env, MAX_DEPTH, SHELLS, Script, Word, after, command_args, is_assignment, normalize, parse,
    program, shell_script, texts,
};

mod documents;
mod wrappers;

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
    check(line, 0)
}

fn check(line: &str, depth: usize) -> bool {
    match parse(line, depth) {
        Ok(script) => launches(&script),
        Err(_) if depth <= MAX_DEPTH && line.contains("<<") => {
            documents::check(line, depth).unwrap_or_else(|| in_arguments(line))
        }
        Err(_) => in_arguments(line),
    }
}

#[derive(Default)]
struct Bindings<'a> {
    variables: HashMap<&'a str, &'a str>,
    aliases: HashMap<&'a str, &'a str>,
}

fn launches(script: &Script) -> bool {
    let mut bindings = Bindings::default();
    script.pipelines.iter().flatten().any(|command| {
        command.nested.iter().any(launches)
            || command.words.iter().flat_map(|w| &w.subs).any(launches)
            || invokes(bind(&command.words, &mut bindings), script.depth, &bindings)
    })
}

/// Keep literal assignments in script order. A PowerShell assignment can
/// have a command on its right-hand side.
fn bind<'a>(words: &'a [Word], bindings: &mut Bindings<'a>) -> &'a [Word] {
    let Some((head, rest)) = words.split_first() else {
        return words;
    };
    if let Some(key) = head.text.strip_prefix('$') {
        if let Some((key, value)) = key.split_once('=') {
            bindings.variables.insert(key, value);
        } else if rest.first().is_some_and(|w| w.text == "=") {
            if let Some(value) = rest.get(1) {
                bindings.variables.insert(key, &value.raw);
            }
            return after(rest, 1);
        }
    }
    let (declarations, target) = match head.text.as_str() {
        "alias" => (rest, &mut bindings.aliases),
        "export" | "local" | "set" => (rest, &mut bindings.variables),
        _ => (words, &mut bindings.variables),
    };
    for word in declarations.iter().take_while(|w| is_assignment(&w.text)) {
        if let Some((key, value)) = word.raw.split_once('=') {
            target.insert(key, value);
        }
    }
    words
}

fn resolve<'a>(word: &'a str, bindings: &Bindings<'a>) -> &'a str {
    let key = word
        .strip_prefix("${")
        .and_then(|s| s.strip_suffix('}'))
        .or_else(|| word.strip_prefix('$'))
        .or_else(|| word.strip_prefix('%')?.strip_suffix('%'));
    key.and_then(|key| bindings.variables.get(key).copied())
        .unwrap_or(word)
}

fn environment(args: &[Word]) -> Result<&[Word], &str> {
    match env_args(args) {
        Env::Split(Some(line)) => Err(&line.text),
        Env::Split(None) => Ok(&[]),
        Env::Words(rest) => {
            for option in &args[..args.len() - rest.len()] {
                let arg = option.text.as_str();
                if let Some(line) = arg
                    .strip_prefix("-S")
                    .or_else(|| arg.strip_prefix("--split-string="))
                {
                    return Err(line);
                }
            }
            Ok(rest)
        }
    }
}

fn invokes(mut words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    while let Some((exe, args)) = program(words) {
        let raw = bindings
            .aliases
            .get(exe.raw.as_str())
            .copied()
            .unwrap_or_else(|| resolve(&exe.raw, bindings));
        let name = normalize(raw);
        if is_naparnik(&name) || is_naparnik(&normalize(&exe.text)) {
            return needs_approval(args.iter().map(|w| w.text.as_str()));
        }
        if raw != exe.raw && raw.contains(char::is_whitespace) {
            return check(raw, depth + 1);
        }
        if let Some((_, value)) = exe.raw.strip_prefix('$').and_then(|s| s.split_once('=')) {
            return is_naparnik(&normalize(value))
                && needs_approval(args.iter().map(|w| w.text.as_str()));
        }
        words = match name.as_str() {
            "env" => match environment(args) {
                Ok(rest) => rest,
                Err(line) => return check(resolve(line, bindings), depth + 1),
            },
            "command" => command_args(args).unwrap_or_default(),
            "find" => return find_commands(args, depth, bindings),
            _ if SHELLS.contains(&name.as_str()) => {
                return shell_script(&texts(args))
                    .is_some_and(|line| check(resolve(line, bindings), depth + 1));
            }
            _ => match wrappers::command(&name, args) {
                Some(rest) => rest,
                None => return wrappers::script(&name, args, depth, bindings),
            },
        };
    }
    false
}

fn find_commands(mut args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    while let Some(i) = args
        .iter()
        .position(|w| matches!(w.text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
    {
        let rest = &args[i + 1..];
        let end = rest
            .iter()
            .position(|w| matches!(w.text.as_str(), ";" | "+"))
            .unwrap_or(rest.len());
        if depth >= MAX_DEPTH {
            return launch_args(rest);
        }
        if invokes(&rest[..end], depth + 1, bindings) {
            return true;
        }
        args = after(rest, end + 1);
    }
    false
}

fn launch_args(args: &[Word]) -> bool {
    let words: Vec<_> = args.iter().map(|word| word.raw.as_str()).collect();
    in_arguments(&words.join(" "))
}

fn is_naparnik(name: &str) -> bool {
    matches!(
        name,
        "naparnik" | "naparnik.cmd" | "naparnik.bat" | "naparnik.ps1"
    )
}

fn needs_approval<'a>(mut args: impl Iterator<Item = &'a str>) -> bool {
    match args.next() {
        Some("--version" | "-V" | "--help" | "-h" | "doctor" | "help") => false,
        Some("exec") => !matches!(args.next(), Some("--help" | "-h")),
        _ => true,
    }
}

fn in_arguments(line: &str) -> bool {
    let mut words = line
        .split(|c: char| c.is_whitespace() || super::ends_word(c) || matches!(c, '\'' | '"' | '`'))
        .filter(|word| !word.is_empty());
    while let Some(word) = words.next() {
        if is_naparnik(&normalize(word)) && needs_approval(words.clone()) {
            return true;
        }
    }
    false
}
