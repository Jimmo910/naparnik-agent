//! One-time approvals for launching Naparnik from a command.

use super::{
    Command, MAX_DEPTH, SHELLS, Script, Word, after, command_args, is_assignment, literal,
    normalize, parse, program, shell_script, texts,
};

mod bindings;
mod blocks;
mod data;
mod documents;
mod inputs;
mod native;
mod wrappers;

use bindings::Bindings;
use wrappers::Launcher;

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

pub(super) fn record_redirect(
    cmd: &mut Command,
    kind: Redirect,
    merge: bool,
    target: Word,
) -> bool {
    let argument = cfg!(windows)
        && kind == Redirect::Write
        && native::redirect_argument(merge, &target.source);
    if argument && let Some(previous) = cmd.words.last_mut() {
        previous.redirect_argument = true;
    }
    let launch = argument && (in_arguments(&target.source) || in_arguments(&target.text));
    cmd.nested.extend(target.subs);
    cmd.redirects.push((kind, target.text));
    launch
}

/// The literal check and the command parser make independent decisions.
/// Only an entire data-only form can cancel a literal match.
pub fn naparnik_launch(line: &str) -> bool {
    let written = literal::naparnik_launch(line);
    evaluate(line, 0, &Bindings::default(), written)
}

fn check(line: &str, depth: usize, bindings: &Bindings<'_>) -> bool {
    evaluate(line, depth, bindings, false)
}

fn evaluate(line: &str, depth: usize, bindings: &Bindings<'_>, written: bool) -> bool {
    if depth > MAX_DEPTH {
        return written;
    }
    inspect(line, depth, bindings, written)
        || (cfg!(windows)
            && bindings.additional_checks()
            && (native::separator_command(line, depth, bindings)
                || native::quoted_command(line, depth, bindings)))
}

fn inspect(line: &str, depth: usize, bindings: &Bindings<'_>, written: bool) -> bool {
    match parse(line, depth) {
        Ok(script) => parsed(line, &script, bindings, written),
        Err(_) => {
            if line.contains("<<")
                && let Some(answer) = documents::check(line, depth, bindings)
            {
                return answer;
            }
            written
                || blocks::in_line(line, depth, bindings)
                || native::cmd_group(line, depth, bindings)
                || (cfg!(windows)
                    && depth == 0
                    && bindings.check_powershell()
                    && blocks::in_line(line, depth, &bindings.for_shell(true)))
        }
    }
}

fn parsed(line: &str, script: &Script, bindings: &Bindings<'_>, written: bool) -> bool {
    (written && !data::only(line, script))
        || native::windows_command(line, script)
        || launches(script, bindings)
        || (cfg!(windows)
            && script.depth == 0
            && bindings.check_powershell()
            && scan(script, &mut bindings.for_shell(true)))
}

fn launches(script: &Script, inherited: &Bindings<'_>) -> bool {
    scan(script, &mut inherited.clone())
}

fn scan<'a>(script: &'a Script, bindings: &mut Bindings<'a>) -> bool {
    scan_output(script, bindings, &mut false)
}

fn scan_output<'a>(script: &'a Script, bindings: &mut Bindings<'a>, output: &mut bool) -> bool {
    if script.redirect_launch && bindings.additional_checks() {
        return true;
    }
    let mut inputs = inputs::Inputs::default();
    for (index, pipeline) in script.pipelines.iter().enumerate() {
        inputs.piped = false;
        let next = script.pipelines.get(index + 1).and_then(|p| p.first());
        if let [command] = pipeline.as_slice()
            && positional_call(&command.words, next, script.depth, bindings)
        {
            return true;
        }
        for command in pipeline {
            for nested in &command.nested {
                let mut piped = false;
                if scan_output(nested, &mut bindings.clone(), &mut piped) {
                    return true;
                }
                if command.words.is_empty() {
                    inputs.piped |= piped;
                }
            }
            if command
                .words
                .iter()
                .flat_map(|w| &w.subs)
                .any(|s| launches(s, bindings))
            {
                return true;
            }
            if bindings.additional_checks()
                && command.words.iter().any(|w| w.redirect_argument)
                && launch_args(&command.words, bindings)
            {
                return true;
            }
            bindings.bind_function(&command.words, next);
            let words = bindings.bind(&command.words);
            if invokes(words, script.depth, bindings)
                || inputs.consumed(command, words, bindings, script.depth)
            {
                return true;
            }
        }
        *output |= inputs.piped;
    }
    false
}

/// Also resolve positional parameters assigned by `set`.
fn positional_call(
    words: &[Word],
    next: Option<&Command>,
    depth: usize,
    bindings: &Bindings<'_>,
) -> bool {
    let ([set, first, ..], Some(next)) = (words, next) else {
        return false;
    };
    if set.source != "set"
        || first.raw.starts_with(['-', '+'])
        || !next.words.iter().any(|word| word.raw.contains('$'))
    {
        return false;
    }
    let mut local = bindings.clone();
    local.positional(words);
    invokes(&next.words, depth, &local)
}

fn direct(exe: &Word, raw: &str, name: &str, text: &str, bindings: &Bindings<'_>) -> bool {
    is_naparnik(name)
        || (raw == exe.raw && is_naparnik(text))
        || (((raw.ends_with(')') && raw.contains("$(")) || raw.ends_with('`')) && in_arguments(raw))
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
    blocks::in_words(words, depth, bindings)
        || assigned_launch(words, depth, bindings)
        || (bindings.has_aliases() && invocation(words, depth, bindings, true))
        || invocation(words, depth, bindings, false)
}

/// Check the command on the right of a PowerShell assignment.
fn assigned_launch(words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let [variable, program, args @ ..] = words else {
        return false;
    };
    if !variable.source.starts_with('$') {
        return false;
    }
    let Some(value) = program.source.strip_prefix('=') else {
        return false;
    };
    if value.starts_with(['\'', '"']) {
        return false;
    }
    assignment_value(value, program, args, depth, bindings)
}

fn assignment_value(
    value: &str,
    program: &Word,
    args: &[Word],
    depth: usize,
    bindings: &Bindings<'_>,
) -> bool {
    if is_naparnik(&normalize(value)) {
        return program_approval(program, args, bindings);
    }
    let expanded = format!("{value} {}", spelling(args));
    check(&expanded, depth + 1, bindings)
}

fn invocation(mut words: &[Word], depth: usize, bindings: &Bindings<'_>, aliases: bool) -> bool {
    let mut checked = std::collections::HashSet::new();
    while let Some((exe, args)) = program(words) {
        let raw = if aliases {
            bindings.program(&exe.raw)
        } else {
            bindings.resolve(&exe.raw)
        };
        if depth < MAX_DEPTH
            && let Some(body) = bindings.function_once(raw, &mut checked)
            && blocks::first_statement(body, depth, bindings)
        {
            return true;
        }
        if raw != exe.raw && (raw.contains(char::is_whitespace) || raw.contains([';', '&', '|'])) {
            let expanded = format!("{raw} {}", spelling(args));
            if check(&expanded, depth + 1, bindings) {
                return true;
            }
        }
        let name = normalize(raw);
        let text = normalize(&exe.text);
        if direct(exe, raw, &name, &text, bindings) {
            return program_approval(exe, args, bindings);
        }
        if let Some((_, value)) = exe.raw.strip_prefix('$').and_then(|s| s.split_once('=')) {
            return assignment_value(value, exe, args, depth, bindings);
        }
        if raw.starts_with('{') && raw.contains(',') && in_arguments(raw) {
            return true;
        }
        let name = if raw == exe.raw && raw.contains('\\') && !super::is_known(&name) {
            &text
        } else {
            &name
        };
        words = match name.as_str() {
            "env" if wrappers::windows_env(args) => return true,
            "." if cfg!(windows) => args,
            "env" => match wrappers::environment(args) {
                Ok(rest) if environment_shell(rest, depth, bindings) => return true,
                Ok(rest) => rest,
                Err(line) => return check(&line, depth + 1, bindings),
            },
            "command" if command_options(args) => match command_args(args) {
                Some(rest) => rest,
                None => return false,
            },
            "find" => return find_commands(args, depth, bindings),
            _ if SHELLS.contains(&name.as_str()) => return shell(args, depth, bindings),
            _ => match wrappers::launcher(name, args) {
                Launcher::Program(rest) => rest,
                Launcher::Uncertain(rest) => return launch_args(rest, bindings),
                Launcher::Other => {
                    return wrappers::script(name, args, depth, bindings)
                        .unwrap_or_else(|| wrappers::argument_launch(name, args, bindings));
                }
            },
        };
    }
    false
}

/// Check the child shell with its own environment as well as the outer one.
fn environment_shell(words: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    if !words.first().is_some_and(|w| is_assignment(&w.text)) {
        return false;
    }
    let Some((exe, args)) = program(words) else {
        return false;
    };
    if !SHELLS.contains(&normalize(&exe.raw).as_str()) {
        return false;
    }
    let mut local = bindings.clone();
    local.bind(words);
    shell(args, depth, &local)
}

fn shell(args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let values = texts(args);
    let Some(line) = shell_script(&values) else {
        return false;
    };
    let index = values.iter().position(|s| *s == line).unwrap_or(0);
    let mut inner = bindings.for_shell(false);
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

/// Keep word boundaries when a program receives a list of arguments.
fn spelling(args: &[Word]) -> String {
    args.iter()
        .map(|w| w.source.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A program such as ssh builds a command string from the argument values.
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

fn program_approval(exe: &Word, args: &[Word], bindings: &Bindings<'_>) -> bool {
    (exe.redirect_argument && bindings.additional_checks()) || needs_approval(args)
}

fn needs_approval(args: &[Word]) -> bool {
    let mut values = Vec::new();
    for word in args {
        if word.source.ends_with('}') {
            if let Some(value) = word.raw.strip_suffix('}').filter(|s| !s.is_empty()) {
                values.push(value);
            }
            break;
        }
        values.push(word.raw.as_str());
    }
    !data::information(&values)
}

fn in_arguments(line: &str) -> bool {
    line.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '\\')))
        .any(|word| !word.is_empty() && is_naparnik(&normalize(word)))
}

#[cfg(test)]
mod tests;
