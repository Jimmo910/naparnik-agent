//! Locate command operands and inline scripts.

mod options;
mod recording;

use super::{
    Bindings, Word, after, check, data, in_arguments, joined, launch_args, needs_approval,
};

pub(super) fn windows_env(args: &[Word]) -> bool {
    cfg!(windows)
        && args.iter().any(|w| {
            w.source.contains(['\'', '"'])
                && (w.raw.contains("\\\"") || w.raw.contains(['‘', '’', '“', '”']))
                && in_arguments(&w.raw)
        })
}

/// Only search operands that can supply a command, script or executable option.
pub(super) fn argument_launch(name: &str, args: &[Word], bindings: &Bindings<'_>) -> bool {
    let option = |flags: &[&str]| {
        args.iter().enumerate().any(|(i, word)| {
            if flags.contains(&word.text.as_str()) {
                return args
                    .get(i + 1)
                    .is_some_and(|w| launch_args(std::slice::from_ref(w), bindings));
            }
            word.text.split_once('=').is_some_and(|(key, value)| {
                flags.contains(&key) && in_arguments(bindings.resolve(value))
            })
        })
    };
    match name {
        "less" => args
            .iter()
            .any(|w| w.text.strip_prefix("+!").is_some_and(in_arguments)),
        "sort" => option(&["--compress-program"]),
        "ruby" | "perl" | "node" | "nodejs" => option(&["-e", "--eval"]),
        _ if name.starts_with("python") => option(&["-c"]),
        "rg" => option(&["--pre"]),
        "install" => option(&["--strip-program"]),
        "tar" => {
            option(&["--use-compress-program", "-I"])
                || (args.first().is_some_and(|w| w.text.contains('I'))
                    && args
                        .get(1)
                        .is_some_and(|w| launch_args(std::slice::from_ref(w), bindings)))
        }
        "printf" | "test" => {
            args.iter().any(|w| w.text == "-v")
                && args
                    .iter()
                    .any(|w| w.text.contains("$(") && in_arguments(&w.text))
        }
        "git" => {
            args.iter().any(|w| w.text == "-c")
                && args
                    .iter()
                    .any(|w| w.text.starts_with("alias.") && in_arguments(&w.text))
        }
        "ionice" | "stdbuf" | "caffeinate" | "systemd-run" | "flock" | "watch" | "chrt"
        | "taskset" | "trap" | "start-process" | "pkexec" | "setsid" | "su" | "runas" | "start" => {
            launch_args(args, bindings)
        }
        _ => false,
    }
}

pub(super) fn environment(args: &[Word]) -> Result<&[Word], String> {
    let mut words = args;
    while let Some((option, rest)) = words.split_first() {
        let arg = option.text.as_str();
        match arg {
            "--" => return Ok(rest),
            "-u" | "--unset" | "-C" | "--chdir" => {
                words = after(rest, 1);
                continue;
            }
            "-i" | "--ignore-environment" | "-" => {
                words = rest;
                continue;
            }
            _ if !arg.starts_with('-') => return Ok(words),
            _ => {}
        }
        let split = arg
            .strip_prefix("--split-string")
            .map(|s| s.trim_start_matches('='))
            .or_else(|| arg.strip_prefix('-')?.split_once('S').map(|(_, s)| s));
        if let Some(value) = split {
            let (line, more) = if value.is_empty() {
                let Some((word, more)) = rest.split_first() else {
                    return Ok(&[]);
                };
                (word.text.as_str(), more)
            } else {
                (value, rest)
            };
            return Err(format!("env {line} {}", super::spelling(more)));
        }
        return Err(super::spelling(args));
    }
    Ok(&[])
}

/// Only skip options whose arity is known, including short clusters.
fn operands<'a>(
    args: &'a [Word],
    switches: &str,
    values: &str,
    long: &[&str],
) -> Option<&'a [Word]> {
    options::Options {
        switches,
        values,
        long_switches: &[],
        long_values: long,
    }
    .operands(args)
    .ok()
}

fn separate_value(short: &str, switches: &str, values: &str) -> Option<bool> {
    let mut chars = short.chars();
    while let Some(c) = chars.next() {
        if values.contains(c) {
            return Some(chars.as_str().is_empty());
        }
        if !switches.contains(c) {
            return None;
        }
    }
    Some(false)
}

pub(super) enum Launcher<'a> {
    Program(&'a [Word]),
    Uncertain(&'a [Word]),
    Other,
}

fn user_option(word: &Word) -> bool {
    let flag = word.text.as_str();
    flag == "--user" || flag.starts_with("--user=") || flag.starts_with("-u")
}

/// Locate the program operand for the launch check.
pub(super) fn launcher<'a>(name: &str, args: &'a [Word]) -> Launcher<'a> {
    let options = match name {
        "strace" => options::STRACE,
        "unshare" => options::UNSHARE,
        "winpty" => options::WINPTY,
        "chroot" => options::CHROOT,
        "runuser" if args.first().is_some_and(user_option) => options::RUNUSER,
        _ => return command(name, args).map_or(Launcher::Other, Launcher::Program),
    };
    match options.operands(args) {
        Ok(rest) if name == "chroot" => Launcher::Program(after(rest, 1)),
        Ok(rest) => Launcher::Program(rest),
        Err(rest) => Launcher::Uncertain(rest),
    }
}

pub(super) fn command<'a>(name: &str, args: &'a [Word]) -> Option<&'a [Word]> {
    match name {
        "ionice" => operands(args, "t", "cn", &["--class", "--classdata"]),
        "stdbuf" => operands(args, "", "ioe", &["--input", "--output", "--error"]),
        "builtin" | "coproc" => Some(args),
        "screen" => screen(args),
        "flock" | "chrt" => operands(args, "", "", &[])?.get(1..),
        "taskset" => operands(args, "c", "", &[])?.get(1..),
        "caffeinate" => operands(args, "dimsu", "tw", &[]),
        "systemd-run" => operands(args, "", "", &[]),
        "nohup" => operands(args, "", "", &[]),
        "setsid" => operands(args, "cfw", "", &[]),
        "exec" => operands(args, "cl", "a", &[]),
        "time" => operands(args, "apv", "of", &["--output", "--format"]),
        "nice" => operands(args, "", "n", &["--adjustment"]),
        "sudo" => operands(
            args,
            "AbEHikKnPSs",
            "ughDpCrtTR",
            &[
                "--user",
                "--group",
                "--host",
                "--chdir",
                "--prompt",
                "--close-from",
                "--role",
                "--type",
                "--command-timeout",
                "--chroot",
            ],
        ),
        "doas" => operands(args, "ns", "uC", &[]),
        "pkexec" => operands(args, "", "", &["--user"]),
        "wsl" => {
            let (direct, rest) = wsl(args)?;
            direct.then_some(rest)
        }
        "start-process" => start_process(args),
        "timeout" => operands(args, "v", "sk", &["--signal", "--kill-after"])?.get(1..),
        "xargs" => operands(
            args,
            "0optxrv",
            "ILnPsEdaJRS",
            &[
                "--max-args",
                "--max-procs",
                "--max-chars",
                "--delimiter",
                "--arg-file",
                "--max-lines",
            ],
        ),
        _ => None,
    }
}

fn screen(mut args: &[Word]) -> Option<&[Word]> {
    while let Some((flag, rest)) = args.split_first() {
        match flag.text.as_str() {
            "-r" | "-x" | "-X" | "-ls" | "-list" | "-wipe" => return Some(&[]),
            "--" => return Some(rest),
            value if value.starts_with('-') => {
                let separate = separate_value(&value[1..], "dmL", "Sp")?;
                args = rest.get(usize::from(separate)..)?;
            }
            _ => break,
        }
    }
    Some(args)
}

/// Whether WSL executes a program directly, and the command after its own options.
fn wsl(mut args: &[Word]) -> Option<(bool, &[Word])> {
    while let Some((word, rest)) = args.split_first() {
        match word.text.as_str() {
            "-e" | "--exec" => return Some((true, rest)),
            "--" => return Some((false, rest)),
            "-d" | "-u" | "--distribution" | "--user" | "--cd" | "--shell-type" => {
                args = rest.get(1..)?;
            }
            _ if word.text.starts_with('-') => return None,
            _ => break,
        }
    }
    Some((false, args))
}

fn start_process(mut args: &[Word]) -> Option<&[Word]> {
    if args.iter().any(|w| {
        w.text.split_once(':').is_some_and(|(flag, _)| {
            flag.trim_start_matches(['-', '–', '—'])
                .eq_ignore_ascii_case("filepath")
        })
    }) {
        return None;
    }
    if let Some(i) = args
        .iter()
        .position(|w| w.text.eq_ignore_ascii_case("-filepath"))
    {
        return Some(&args[i + 1..]);
    }
    if args.iter().any(|w| w.text.ends_with(',')) {
        return None;
    }
    while let Some((word, rest)) = args.split_first() {
        args = match word.text.to_ascii_lowercase().as_str() {
            "-workingdirectory"
            | "-verb"
            | "-windowstyle"
            | "-argumentlist"
            | "-redirectstandardoutput"
            | "-redirectstandarderror"
            | "-redirectstandardinput" => rest.get(1..)?,
            "-wait" | "-passthru" | "-nonewwindow" => rest,
            _ if word.text.starts_with('-') => return None,
            _ => break,
        };
    }
    Some(args)
}

fn tmux(args: &[Word], depth: usize, bindings: &Bindings<'_>) -> Option<bool> {
    let (action, rest) = operands(args, "", "LSf", &[])?.split_first()?;
    let command = match action.text.as_str() {
        "new" | "new-session" => operands(rest, "dAPD", "snctexyF", &[]),
        "neww" | "new-window" | "splitw" | "split-window" => {
            operands(rest, "abdfhIkPvZ", "lnpctexyF", &[])
        }
        "respawnw" | "respawn-window" | "respawnp" | "respawn-pane" => {
            operands(rest, "k", "cet", &[])
        }
        "send" | "send-keys" => {
            let mut keys = operands(rest, "FHKlMRX", "Nt", &[])?;
            while let Some((last, remaining)) = keys.split_last() {
                if !matches!(last.text.as_str(), "Enter" | "C-m" | "KPEnter") {
                    break;
                }
                keys = remaining;
            }
            return Some(check(&joined(keys), depth + 1, bindings));
        }
        "pipep" | "pipe-pane" => operands(rest, "IOo", "t", &[]),
        "run" | "run-shell" => operands(rest, "bC", "cdt", &[]),
        "if" | "if-shell" => {
            let scripts = operands(rest, "bF", "t", &[])?;
            return Some(scripts.iter().any(|w| check(&w.raw, depth + 1, bindings)));
        }
        _ => return None,
    }?;
    Some(match command {
        [line] => check(&line.raw, depth + 1, bindings),
        _ => depth < super::MAX_DEPTH && super::invokes(command, depth + 1, bindings),
    })
}

pub(super) fn ssh_command(args: &[Word]) -> Option<&[Word]> {
    let opts = operands(args, "46AaCfGgKkMNnqsTtVvXxYy", "piloFJLRDbcESW", &[])?;
    opts.get(1..)
}

/// Check the common form and the command positions specific to Linux and BSD.
fn recorded_command(args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let shell = bindings.for_shell(false);
    let runs = |line: &str| check(line, depth + 1, &shell);
    let base = script_command(args);
    if base.as_deref().is_some_and(runs) {
        return true;
    }
    if !bindings.additional_checks() {
        return false;
    }
    let linux = recording::linux(args);
    let bsd = operands(args, "aeFfkqrw", "tT", &[]).and_then(script_command);
    (linux != base && linux.as_deref().is_some_and(runs))
        || (bsd != base && bsd != linux && bsd.as_deref().is_some_and(runs))
        || dash_output(args).is_some_and(|command| runs(&super::spelling(command)))
}

/// BSD script accepts a single dash as the output file.
fn dash_output(args: &[Word]) -> Option<&[Word]> {
    let at = args.iter().position(|w| w.text == "-")?;
    let rest = operands(&args[..at], "aeFfkqrw", "tT", &[])?;
    rest.is_empty().then_some(&args[at + 1..])
}

/// Options may follow the output file, up to the first word of the inner command.
fn script_command(args: &[Word]) -> Option<String> {
    let mut words = args;
    let mut output = false;
    while let Some((word, rest)) = words.split_first() {
        let flag = word.text.as_str();
        if flag == "--" {
            return Some(super::spelling(if output { rest } else { rest.get(1..)? }));
        }
        if let Some(line) = command_option(flag, rest) {
            return Some(line);
        }
        match flag {
            "-T" | "--log-timing" => words = rest.get(1..)?,
            "-O" | "--log-out" => {
                output = true;
                words = rest.get(1..)?;
            }
            _ if flag.starts_with('-') => words = rest,
            _ if output => return Some(super::spelling(words)),
            _ => {
                output = true;
                words = rest;
            }
        }
    }
    None
}

fn command_option(flag: &str, rest: &[Word]) -> Option<String> {
    let value = match flag {
        "--command" | "-c" => "",
        _ if flag.starts_with("--") => flag.strip_prefix("--command=")?,
        _ => flag.strip_prefix('-')?.split_once('c')?.1,
    };
    if value.is_empty() {
        Some(rest.first()?.raw.clone())
    } else {
        Some(value.to_owned())
    }
}

pub(super) fn script(
    name: &str,
    args: &[Word],
    depth: usize,
    bindings: &Bindings<'_>,
) -> Option<bool> {
    let script = match name {
        "eval" => args,
        "iex" | "invoke-expression" => {
            operands(args, "", "", &[]).unwrap_or_else(|| after(args, 1))
        }
        "tmux" => return tmux(args, depth, &bindings.for_shell(false)),
        "script" => return Some(recorded_command(args, depth, bindings)),
        "watch" => operands(args, "bcdgptx", "n", &["--interval"])?,
        "trap" => args.get(..1)?,
        "ssh" => ssh_command(args)?,
        "cmd" | "pwsh" | "powershell" => {
            let at = args.iter().position(|w| {
                matches!(
                    w.text.to_ascii_lowercase().as_str(),
                    "-command" | "-c" | "/c" | "/k"
                )
            })?;
            &args[at + 1..]
        }
        "wsl" => wsl(args)?.1,
        _ if data::prints_literal(name, args) => return Some(false),
        "cargo" => return cargo_run(args),
        "schtasks" => {
            let i = args
                .iter()
                .position(|w| w.text.eq_ignore_ascii_case("/tr"))?;
            &args[i + 1..]
        }
        _ => return None,
    };
    if matches!(name, "cmd" | "pwsh" | "powershell") {
        return Some(super::native::script(name, script, depth, bindings));
    }
    if matches!(name, "wsl" | "ssh" | "watch" | "trap") {
        let shell = bindings.for_shell(false);
        return Some(check(shell.resolve(&joined(script)), depth + 1, &shell));
    }
    Some(check(
        bindings.resolve(&joined(script)),
        depth + 1,
        bindings,
    ))
}

fn cargo_run(args: &[Word]) -> Option<bool> {
    let start = args.iter().position(|w| !w.text.starts_with(['+', '-']))?;
    let (verb, rest) = args[start..].split_first()?;
    if !matches!(verb.text.as_str(), "run" | "r") {
        return None;
    }
    let end = rest
        .iter()
        .position(|w| w.text == "--")
        .unwrap_or(rest.len());
    let options = &rest[..end];
    let target = options.windows(2).any(|pair| {
        matches!(
            (pair[0].text.as_str(), pair[1].text.as_str()),
            ("--bin", "naparnik") | ("-p" | "--package", "naparnik-cli")
        )
    }) || options.iter().any(|w| {
        matches!(
            w.text.as_str(),
            "--bin=naparnik" | "--package=naparnik-cli" | "-p=naparnik-cli" | "-pnaparnik-cli"
        )
    });
    target.then(|| needs_approval(after(rest, end + 1)))
}
