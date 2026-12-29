//! Complete forms in which the program name is a query, a path or literal text.

use super::{Script, Word, is_assignment, is_naparnik, normalize, texts};

/// A flag must belong to the CLI. In particular, a task after `--` is data
/// passed to exec even when it spells the name of a help flag.
pub(super) fn information(args: &[&str]) -> bool {
    match args {
        ["doctor", ..] => true,
        ["help", path @ ..] => command_path(path),
        [path @ .., "--help" | "-h" | "--version" | "-V"] => {
            let commands: Vec<_> = path
                .iter()
                .copied()
                .filter(|word| !matches!(*word, "--no-tui" | "--json"))
                .collect();
            command_path(&commands)
        }
        _ => false,
    }
}

fn command_path(path: &[&str]) -> bool {
    matches!(
        path,
        [] | ["budget"
            | "login"
            | "logout"
            | "doctor"
            | "sessions"
            | "resume"
            | "exec"
            | "attachments"
            | "mcp"
            | "sandbox"
            | "project-info"
            | "acp"
            | "completions"]
            | ["mcp", "list" | "login" | "logout"]
            | ["sessions", "delete" | "archive" | "unarchive"]
            | ["attachments", "consent" | "status" | "forget"]
            | ["sandbox", "clean"]
    )
}

/// A leading long flag selects the top-level help or version display.
/// Match the entire input as plain words, including the program name.
pub(super) fn leading_information(line: &str) -> bool {
    let mut words = line.split([' ', '\t']).filter(|w| !w.is_empty());
    if words.next() != Some("naparnik") {
        return false;
    }
    match (words.next(), words.next(), words.next()) {
        (Some("--help"), Some(name), None) => command_path(&[name]),
        (Some("--version"), Some("--json"), None) => true,
        _ => false,
    }
}

/// Only the path may have one pair of surrounding quotes.
fn plain_program(exe: &Word) -> bool {
    let source = exe.source.as_str();
    let path = match source.chars().next() {
        Some(quote @ ('\'' | '"')) => source[1..].strip_suffix(quote),
        _ if !source.contains(' ') => Some(source),
        _ => None,
    };
    path == Some(exe.raw.as_str())
        && !exe.raw.ends_with('\\')
        && exe
            .raw
            .chars()
            .all(|c| c.is_alphanumeric() || " -._/\\:~".contains(c))
}

fn plain_information(exe: &Word, args: &[Word]) -> bool {
    plain_program(exe)
        && args
            .iter()
            .all(|w| w.source == w.raw && w.raw.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && information(&texts(args))
}

pub(super) fn information_character(c: char) -> bool {
    c.is_alphanumeric() || " \t-._/\\:~=,\"'|&".contains(c)
}

fn information_filter(word: &Word) -> bool {
    let name = word.source.as_str();
    matches!(name, "head" | "tail" | "grep" | "cat" | "wc" | "findstr")
        || ["Select-Object", "Select-String", "Out-String"]
            .iter()
            .any(|cmdlet| name.eq_ignore_ascii_case(cmdlet))
}

/// Only a plain Naparnik query with optional cd PATH && and filters, without redirection.
fn information_only(line: &str, script: &Script) -> bool {
    if !line.chars().all(information_character)
        || line.ends_with('\\')
        || line.contains("\\\"")
        || line.contains("\\'")
    {
        return false;
    }
    let (start, pipeline) = match (line.split_once("&&"), script.pipelines.as_slice()) {
        (None, [pipeline]) => (line, pipeline),
        (Some((prefix, tail)), [dir, pipeline]) if !tail.starts_with('&') => {
            let [cmd] = dir.as_slice() else { return false };
            let [cd, path] = cmd.words.as_slice() else {
                return false;
            };
            if cd.source != "cd"
                || path.raw.is_empty()
                || !plain_program(path)
                || prefix.trim().strip_prefix("cd").map(str::trim_start)
                    != Some(path.source.as_str())
            {
                return false;
            }
            (tail, pipeline)
        }
        _ => return false,
    };
    let Some((first, filters)) = pipeline.split_first() else {
        return false;
    };
    let Some((exe, args)) = first.words.split_first() else {
        return false;
    };
    let start = start.trim_start();
    let command = start.strip_prefix('&').unwrap_or(start).trim_start();
    command.starts_with(&exe.source)
        && is_naparnik(&normalize(&exe.raw))
        && plain_information(exe, args)
        && !command.contains('&')
        && command.matches('|').count() == filters.len()
        && filters
            .iter()
            .all(|stage| stage.words.first().is_some_and(information_filter))
}

pub(super) fn only(line: &str, script: &Script) -> bool {
    if information_only(line, script) {
        return true;
    }
    let [pipeline] = script.pipelines.as_slice() else {
        return false;
    };
    let [cmd] = pipeline.as_slice() else {
        return false;
    };
    // The remaining exceptions require a single command without separators.
    if line.contains(|c: char| {
        (c.is_whitespace() && !matches!(c, ' ' | '\t')) || ";|&()<>#`{}$‘’‚‛“”„".contains(c)
    }) || !cmd.nested.is_empty()
        || !cmd.redirects.is_empty()
        || cmd.words.iter().any(|w| !w.subs.is_empty())
    {
        return false;
    }
    let Some((exe, args)) = cmd.words.split_first() else {
        return false;
    };
    single(&exe.raw.to_ascii_lowercase(), args)
}

fn single(name: &str, args: &[Word]) -> bool {
    match name {
        "find" => matches!(texts(args).as_slice(), [_, "-exec", "echo", _, "+"]),
        "env" => environment(args),
        "wsl" => wsl(args),
        "start-process" => process(args),
        "time" => matches!(texts(args).as_slice(), ["ls", _]),
        "sudo" => matches!(
            texts(args).as_slice(),
            ["cp", _, _] | ["-nu", _, "cp", _, _]
        ),
        "timeout" => matches!(texts(args).as_slice(), [seconds, "env", ..]
            if seconds.parse::<u64>().is_ok() && environment(&args[2..])),
        "xargs" => matches!(texts(args).as_slice(), ["-n" | "-0n", "1", "echo", _]),
        _ => false,
    }
}

fn environment(args: &[Word]) -> bool {
    if cfg!(windows) {
        return false;
    }
    let rest = match args {
        [option, rest @ ..] if option.raw == "-i" => rest,
        _ => args,
    };
    rest.iter()
        .find(|w| !is_assignment(&w.text))
        .is_some_and(|exe| exe.raw == "echo")
}

fn wsl(args: &[Word]) -> bool {
    matches!(
        texts(args).as_slice(),
        ["--", "ls", _] | ["-d", _, "--", "ls", _]
    ) && args.iter().all(|w| {
        w.raw
            .chars()
            .all(|c| c.is_alphanumeric() || "-._/".contains(c))
    })
}

fn process(args: &[Word]) -> bool {
    let [first, second, third, last] = args else {
        return false;
    };
    literal(last)
        && ((first.raw.eq_ignore_ascii_case("-filepath")
            && second.raw.eq_ignore_ascii_case("echo")
            && third.raw.eq_ignore_ascii_case("-argumentlist"))
            || (first.raw.eq_ignore_ascii_case("-workingdirectory")
                && literal(second)
                && third.raw.eq_ignore_ascii_case("echo")))
}

fn literal(word: &Word) -> bool {
    !word.raw.is_empty()
        && !word.raw.starts_with('-')
        && word
            .raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._/\\:~".contains(c))
}

pub(super) fn prints_literal(name: &str, args: &[Word]) -> bool {
    if !cfg!(windows)
        && matches!(name, "python" | "python3")
        && let [flag, script] = args
        && flag.text == "-c"
        && let Some(literal) = script
            .text
            .trim()
            .strip_prefix("print(")
            .and_then(|s| s.strip_suffix(')'))
        && let Some(quote @ ('\'' | '"')) = literal.chars().next()
        && let Some(value) = literal[1..].strip_suffix(quote)
    {
        return !value.contains([quote, '\\', ';', '|', '&', '(', ')', '`', '\r', '\n']);
    }
    false
}
