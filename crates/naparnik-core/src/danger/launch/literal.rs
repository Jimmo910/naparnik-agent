//! Check the written command independently of variables and aliases.

use super::{
    Env, SHELLS, Script, Word, command_args, env_args, in_arguments, is_naparnik, joined,
    normalize, parse, program, shell_script, texts,
};

pub(super) fn asks(script: &Script) -> bool {
    script.pipelines.iter().flatten().any(|command| {
        command.nested.iter().any(asks)
            || command.words.iter().flat_map(|w| &w.subs).any(asks)
            || invokes(&command.words, script.depth)
    })
}

fn embedded(line: &str, depth: usize) -> bool {
    match parse(line, depth + 1) {
        Ok(script) => asks(&script),
        Err(_) => in_arguments(line),
    }
}

fn invokes(mut words: &[Word], depth: usize) -> bool {
    while let Some((exe, args)) = program(words) {
        let name = normalize(&exe.raw);
        if is_naparnik(&name) || is_naparnik(&normalize(&exe.text)) {
            return true;
        }
        words = match name.as_str() {
            "env" if cfg!(windows) && in_arguments(&joined(args)) => return true,
            "env" => match env_args(args) {
                Env::Words(rest) => rest,
                Env::Split(line) => return line.is_some_and(|s| embedded(&s.text, depth)),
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
        return shell_script(&texts(args)).is_some_and(|line| embedded(line, depth));
    }
    match name {
        "find" => args
            .iter()
            .position(|w| matches!(w.text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir"))
            .is_some_and(|i| in_arguments(&joined(&args[i + 1..]))),
        "exec" | "time" | "nice" | "timeout" | "xargs" | "sudo" | "doas" | "su" | "runas"
        | "eval" | "cmd" | "pwsh" | "powershell" | "start-process" | "start" | "wsl" | "ssh" => {
            in_arguments(&joined(args))
        }
        _ => false,
    }
}
