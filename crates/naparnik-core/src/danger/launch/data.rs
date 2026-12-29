//! Complete forms in which the program name is a query, a path or literal text.

use super::super::Command;
use super::{Script, Word, is_assignment, is_naparnik, needs_approval, normalize, texts};

pub(super) fn only(line: &str, script: &Script) -> bool {
    let [first, rest @ ..] = script.pipelines.as_slice() else {
        return false;
    };
    // Count separators in the original text, including inside quotes.
    let separators = || {
        line.chars().filter(|&c| {
            (c.is_whitespace() && !matches!(c, ' ' | '\t'))
                || matches!(
                    c,
                    ';' | '|' | '&' | '(' | ')' | '<' | '>' | '#' | '`' | '{' | '}'
                )
        })
    };
    match (first.as_slice(), rest) {
        ([cmd], []) if !line.contains('$') => {
            let Some((exe, args)) = plain(cmd).and_then(|w| w.split_first()) else {
                return false;
            };
            let name = exe.raw.to_ascii_lowercase();
            if separators().next().is_none() {
                return single(&name, args);
            }
            !cfg!(windows) && separators().eq(['(', ')']) && prints_literal(&name, args)
        }
        ([left, right], []) if !cfg!(windows) && separators().eq(['|']) => {
            plain(left).is_some_and(|w| matches!(texts(w).as_slice(), ["echo", _]))
                && plain(right).is_some_and(|w| matches!(texts(w).as_slice(), ["wc"]))
        }
        ([assignment], [next]) if !cfg!(windows) && separators().eq([';']) => {
            let ([display], Some(words)) = (next.as_slice(), plain(assignment)) else {
                return false;
            };
            plain(display).is_some_and(|args| displayed_string(words, args))
        }
        _ => false,
    }
}

fn plain(command: &Command) -> Option<&[Word]> {
    (!command.words.is_empty()
        && command.nested.is_empty()
        && command.here_strings.is_empty()
        && command.words.iter().all(|w| w.subs.is_empty()))
    .then_some(&command.words)
}

fn displayed_string(words: &[Word], display: &[Word]) -> bool {
    let ([assignment], [cmd, arg]) = (words, display) else {
        return false;
    };
    let Some(name) = assignment.raw.strip_suffix("=naparnik") else {
        return false;
    };
    !assignment.quoted
        && is_assignment(&assignment.raw)
        && cmd.raw == "echo"
        && arg.raw.strip_prefix('$') == Some(name)
}

fn single(name: &str, args: &[Word]) -> bool {
    if is_naparnik(&normalize(name)) {
        return !needs_approval(args.iter().map(|w| w.text.as_str()));
    }
    if program(name, args) {
        return true;
    }
    match name {
        "command" => matches!(texts(args).as_slice(), ["-v" | "-V", _]),
        "find" => matches!(
            texts(args).as_slice(),
            [_, "-name" | "-iname", _] | [_, "-exec", "echo", _, "+"]
        ),
        "cargo" => matches!(
            texts(args).as_slice(),
            [
                "run" | "r",
                "--bin",
                "naparnik",
                "--",
                "-h" | "--help" | "--version" | "-V"
            ]
        ),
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
    let rest = match args {
        [option, rest @ ..] if option.raw == "-i" => rest,
        _ => args,
    };
    let mut words = rest.iter().skip_while(|w| is_assignment(&w.text));
    let Some(exe) = words.next() else {
        return false;
    };
    exe.raw == "echo"
        || (is_naparnik(&normalize(&exe.raw)) && !needs_approval(words.map(|w| w.text.as_str())))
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

pub(super) fn program(name: &str, args: &[Word]) -> bool {
    match name {
        "git" => git(args),
        "rg" | "head" | "mkdir" | "ls" | "get-childitem" => matches!(args, [word] if literal(word)),
        "rm" => matches!(args, [flag, path] if flag.raw == "-r" && literal(path)),
        "cp" => matches!(args, [src, dst] if literal(src) && literal(dst)),
        "echo" => true,
        _ => false,
    }
}

fn git(args: &[Word]) -> bool {
    let words = texts(args);
    matches!(words.as_slice(), ["commit", "-m", _])
        || matches!(args, [flag, dir, verb] if flag.raw == "-C" && literal(dir) && verb.raw == "status")
        || matches!(args, [verb, path] if matches!(verb.raw.as_str(), "diff" | "show") && literal(path))
}

pub(super) fn prints_literal(name: &str, args: &[Word]) -> bool {
    if matches!(name, "python" | "python3")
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
        return !value.contains([quote, '\\']);
    }
    false
}
