//! Complete forms in which the program name is a query, a path or literal text.

use super::{Script, Word, is_assignment, is_naparnik, normalize, texts};

/// A flag must belong to the CLI. In particular, a task after `--` is data
/// passed to exec even when it spells the name of a help flag.
pub(super) fn information(args: &[&str]) -> bool {
    match args {
        ["doctor", ..] => true,
        ["help", path @ ..] => command_path(path),
        [path @ .., "--help" | "-h" | "--version" | "-V"] => {
            let mut words = path.iter().copied();
            let mut commands = Vec::new();
            while let Some(word) = words.next() {
                match word {
                    "--no-tui" | "--json" => {}
                    "--base-url" | "--workmate-workspace" | "--cwd" | "--mode" => {
                        if words.next().is_none_or(|value| value.starts_with('-')) {
                            return false;
                        }
                    }
                    _ => commands.push(word),
                }
            }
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

/// A pipe or redirect can carry help output. Keep independent literal
/// matches in other commands, substitutions and redirect targets.
fn information_only(script: &Script) -> bool {
    let mut found = false;
    for cmd in script.pipelines.iter().flatten() {
        if !cmd.nested.is_empty()
            || cmd.words.iter().any(|w| {
                !w.subs.is_empty()
                    || w.source
                        .contains([';', '|', '&', '(', ')', '`', '{', '}', '$', '\n', '\r'])
            })
        {
            return false;
        }
        let Some((exe, args)) = cmd.words.split_first() else {
            return false;
        };
        if is_naparnik(&normalize(&exe.raw)) {
            if !information(&args.iter().map(|w| w.raw.as_str()).collect::<Vec<_>>()) {
                return false;
            }
            found = true;
        } else if super::literal::naparnik_launch(&super::spelling(&cmd.words)) {
            return false;
        }
    }
    found
}

pub(super) fn only(line: &str, script: &Script) -> bool {
    if information_only(script) {
        return true;
    }
    let [pipeline] = script.pipelines.as_slice() else {
        return false;
    };
    let [cmd] = pipeline.as_slice() else {
        return false;
    };
    // Check separators before applying any quoting rules.
    if line.contains(|c: char| {
        (c.is_whitespace() && !matches!(c, ' ' | '\t'))
            || matches!(
                c,
                ';' | '|' | '&' | '(' | ')' | '<' | '>' | '#' | '`' | '{' | '}' | '$'
            )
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
    let mut words = rest.iter().skip_while(|w| is_assignment(&w.text));
    let Some(exe) = words.next() else {
        return false;
    };
    exe.raw == "echo"
        || (is_naparnik(&normalize(&exe.raw))
            && information(&words.map(|w| w.raw.as_str()).collect::<Vec<_>>()))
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
