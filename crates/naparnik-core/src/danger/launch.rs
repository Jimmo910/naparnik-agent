//! One-time approvals for launching Naparnik from a command.

use super::{
    Env, MAX_DEPTH, SHELLS, Script, Word, after, command_args, is_assignment, normalize, parse,
    program, shell_script, texts,
};

mod bindings;
mod documents;
mod wrappers;

use bindings::Bindings;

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
        Ok(script) => launches(&script, bindings),
        Err(_) if depth <= MAX_DEPTH && line.contains("<<") => {
            documents::check(line, depth, bindings).unwrap_or_else(|| in_arguments(line))
        }
        Err(_) => in_arguments(line),
    }
}

fn launches(script: &Script, inherited: &Bindings<'_>) -> bool {
    scan(script, &mut inherited.clone())
}

fn scan<'a>(script: &'a Script, bindings: &mut Bindings<'a>) -> bool {
    for pipeline in &script.pipelines {
        for (i, command) in pipeline.iter().enumerate() {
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
            if invokes(words, script.depth, bindings) {
                return true;
            }
            if command
                .here_strings
                .iter()
                .any(|s| in_arguments(s) || check(bindings.resolve(s), script.depth + 1, bindings))
            {
                return true;
            }
            if i > 0
                && reads_script(words, bindings)
                && pipeline[..i].iter().any(|input| launch_args(&input.words))
            {
                return true;
            }
        }
    }
    false
}

fn reads_script(words: &[Word], bindings: &Bindings<'_>) -> bool {
    program(words).is_some_and(|(exe, _)| {
        let name = normalize(bindings.program(&exe.text));
        super::is_interpreter(&name)
            || matches!(
                name.as_str(),
                "iex" | "invoke-expression" | "pwsh" | "powershell"
            )
    })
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

fn invokes(mut words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let original = words;
    while let Some((exe, args)) = program(words) {
        let raw = bindings.program(&exe.raw);
        let name = normalize(raw);
        let text = normalize(&exe.text);
        if direct(exe, &name, &text, bindings) {
            return needs_approval(args.iter().map(|w| w.text.as_str()));
        }
        if raw != exe.raw && raw.contains(char::is_whitespace) {
            let expanded = format!("{raw} {}", joined(args));
            return launch_args(original) || check(&expanded, depth + 1, bindings);
        }
        if let Some((_, value)) = exe.raw.strip_prefix('$').and_then(|s| s.split_once('=')) {
            return is_naparnik(&normalize(value))
                && needs_approval(args.iter().map(|w| w.text.as_str()));
        }
        let name = if raw == exe.raw && raw.contains('\\') && !super::is_known(&name) {
            &text
        } else {
            &name
        };
        words = match name.as_str() {
            "env" => match wrappers::environment(args) {
                Ok(rest) => rest,
                Err(line) => return launch_args(args) || check(&line, depth + 1, bindings),
            },
            "command" if command_options(args) => match command_args(args) {
                Some(rest) => rest,
                None => return false,
            },
            "find" => return find_commands(args, depth, bindings),
            _ if SHELLS.contains(&name.as_str()) => {
                return shell_script(&texts(args)).map_or_else(
                    || launch_args(args),
                    |line| check(bindings.resolve(line), depth + 1, bindings),
                );
            }
            _ if wrappers::data(name, args) => return false,
            _ => match wrappers::command(name, args) {
                Some(rest) if !rest.is_empty() => rest,
                _ => {
                    return wrappers::script(name, args, depth, bindings)
                        .unwrap_or_else(|| launch_args(original));
                }
            },
        };
    }
    launch_args(original)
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
    in_arguments(&joined(args))
        || args
            .iter()
            .any(|w| w.raw != w.text && in_arguments(&w.text))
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
        if is_naparnik(&normalize(word))
            && !matches!(
                words.clone().next(),
                Some("--version" | "--help" | "doctor")
            )
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
