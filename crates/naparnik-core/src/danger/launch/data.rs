//! Complete forms in which the program name is a query, a path or literal text.

use super::super::Command;
use super::{Script, Word, is_assignment, is_naparnik, needs_approval, normalize, texts};

pub(super) fn only(script: &Script) -> bool {
    let [first, rest @ ..] = script.pipelines.as_slice() else {
        return false;
    };
    match (first.as_slice(), rest) {
        ([cmd], []) => plain(cmd).is_some_and(single),
        ([left, right], []) => {
            plain(left).is_some_and(|w| w[0].raw == "echo")
                && plain(right).is_some_and(|w| w[0].raw == "wc")
        }
        ([assignment], [next]) => {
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
        && command
            .words
            .iter()
            .all(|w| w.subs.is_empty() && !w.raw.contains(['{', '}'])))
    .then_some(&command.words)
}

fn displayed_string(words: &[Word], display: &[Word]) -> bool {
    if let [assignment] = words
        && is_assignment(&assignment.raw)
        && let Some((var, _)) = assignment.raw.split_once('=')
    {
        return matches!(display, [cmd, arg] if cmd.raw == "echo" && arg.raw.strip_prefix('$') == Some(var));
    }
    let name = match words {
        [var, eq, literal] if eq.text == "=" && literal.quoted => var.raw.as_str(),
        [assignment] if assignment.quoted => {
            let Some((var, _)) = assignment.raw.split_once('=') else {
                return false;
            };
            var
        }
        _ => return false,
    };
    matches!(display, [cmd, arg] if name.starts_with('$') && arg.raw == name
        && matches!(cmd.text.to_ascii_lowercase().as_str(),
            "echo" | "write-output" | "test-path" | "get-process"))
}

fn single(words: &[Word]) -> bool {
    let Some((exe, args)) = words.split_first() else {
        return false;
    };
    let name = exe.raw.to_ascii_lowercase();
    if is_naparnik(&normalize(&name)) {
        return !needs_approval(args.iter().map(|w| w.text.as_str()));
    }
    if program(&name, args) || prints_literal(&name, args) {
        return true;
    }
    match name.as_str() {
        "command" => matches!(texts(args).as_slice(), ["-v" | "-V", _]),
        "find" => matches!(
            texts(args).as_slice(),
            [_, "-name" | "-iname", _] | [_, "-exec", "echo", _, "+" | ";"]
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
    let words: Vec<_> = args.iter().map(|w| w.text.to_ascii_lowercase()).collect();
    let parts: Vec<_> = words.iter().map(String::as_str).collect();
    matches!(
        parts.as_slice(),
        ["-filepath", "echo", "-argumentlist", _] | ["-workingdirectory", _, "echo", _]
    ) && !parts.iter().any(|arg| arg.ends_with(','))
}

pub(super) fn program(name: &str, args: &[Word]) -> bool {
    match name {
        "git" => git(args),
        "rg" | "head" | "tail" | "less" | "sort" | "uniq" | "diff" | "mkdir" | "touch"
        | "rmdir" | "chmod" | "ln" | "tar" | "tree" | "du" | "dir" | "get-childitem"
        | "get-content" | "set-location" | "select-string" | "copy-item" | "move-item"
        | "remove-item" | "new-item" | "install" => {
            args.iter().all(|w| !w.text.starts_with(['-', '+']))
        }
        "rm" => args
            .iter()
            .all(|w| !w.text.starts_with('-') || matches!(w.text.as_str(), "-r" | "--")),
        "ls" | "cp" | "mv" | "cat" | "echo" | "grep" | "test" | "stat" | "file" | "printf"
        | "wc" | "tee" | "cd" | "which" | "where" | "type" | "get-process" | "write-output"
        | "test-path" => true,
        _ => false,
    }
}

fn git(args: &[Word]) -> bool {
    let words = texts(args);
    let command = match words.as_slice() {
        ["-C", _, rest @ ..] => rest,
        other => other,
    };
    matches!(command, ["commit", "-m", _])
        || matches!(command, ["add" | "diff" | "show" | "status" | "grep" | "log", rest @ ..]
            if rest.iter().all(|arg| !arg.starts_with('-')))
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
