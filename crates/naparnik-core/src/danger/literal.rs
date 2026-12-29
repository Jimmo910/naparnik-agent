//! One-time approvals for launching Naparnik from a command.
//! This fixed copy defines the literal rule. Extend the parser in launch.rs.

use super::{
    Env, SHELLS, Script, Word, command_args, is_assignment, normalize, parse, program,
    shell_script, texts,
};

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
        Err(_) => in_arguments(line),
    }
}

fn launches(script: &Script) -> bool {
    script.pipelines.iter().flatten().any(|command| {
        command.nested.iter().any(launches)
            || command.words.iter().flat_map(|w| &w.subs).any(launches)
            || invokes(&command.words, script.depth)
    })
}

fn invokes(mut words: &[Word], depth: usize) -> bool {
    while let Some((exe, args)) = program(words) {
        let name = normalize(&exe.raw);
        if name == "naparnik" || normalize(&exe.text) == "naparnik" {
            return needs_approval(args.first().map(|word| word.text.as_str()));
        }
        words = match name.as_str() {
            "env" => match env_args(args) {
                Env::Words(rest) => rest,
                Env::Split(line) => return line.is_some_and(|s| check(&s.text, depth + 1)),
            },
            "command" => command_args(args).unwrap_or_default(),
            "nohup" => args,
            _ => return wrapped(&name, args, depth),
        };
    }
    false
}

fn wrapped(name: &str, args: &[Word], depth: usize) -> bool {
    if SHELLS.contains(&name) {
        return shell_script(&texts(args)).is_some_and(|script| check(script, depth + 1));
    }
    match name {
        "find" => args
            .iter()
            .position(|w| matches!(w.text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
            .is_some_and(|i| launch_args(&args[i + 1..])),
        "exec" | "time" | "nice" | "timeout" | "xargs" | "sudo" | "doas" | "su" | "runas"
        | "eval" | "cmd" | "pwsh" | "powershell" | "start-process" | "start" | "wsl" | "ssh" => {
            launch_args(args)
        }
        _ => false,
    }
}

fn launch_args(args: &[Word]) -> bool {
    let words: Vec<_> = args.iter().map(|word| word.raw.as_str()).collect();
    in_arguments(&words.join(" "))
}

fn needs_approval(first: Option<&str>) -> bool {
    !matches!(first, Some("--version" | "--help" | "doctor"))
}

fn in_arguments(line: &str) -> bool {
    let mut words = line
        .split(|c: char| c.is_whitespace() || super::ends_word(c) || matches!(c, '\'' | '"' | '`'))
        .filter(|word| !word.is_empty())
        .peekable();
    while let Some(word) = words.next() {
        if normalize(word) == "naparnik" && needs_approval(words.peek().copied()) {
            return true;
        }
    }
    false
}
