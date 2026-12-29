//! Complete forms in which the program name is a query, a path or literal text.

use super::{Script, Word, is_assignment, is_naparnik, needs_approval, normalize, texts};

pub(super) fn only(line: &str, script: &Script) -> bool {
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
    if is_naparnik(&normalize(name)) {
        return !needs_approval(args.iter().map(|w| w.raw.as_str()));
    }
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
        || (is_naparnik(&normalize(&exe.raw)) && !needs_approval(words.map(|w| w.raw.as_str())))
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
