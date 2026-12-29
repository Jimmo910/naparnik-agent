//! Locate command operands and inline scripts.

use super::{Bindings, Word, after, check, data, joined, launch_args, needs_approval};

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
            return Err(format!("env {line} {}", joined(more)));
        }
        return Err(joined(args));
    }
    Ok(&[])
}

/// Only skip options whose arity is known, including short clusters.
fn operands<'a>(
    mut args: &'a [Word],
    switches: &str,
    values: &str,
    long: &[&str],
) -> Option<&'a [Word]> {
    while let Some((option, rest)) = args.split_first() {
        let flag = option.text.as_str();
        if flag == "--" {
            return Some(rest);
        }
        let Some(short) = flag.strip_prefix('-') else {
            break;
        };
        let separate = if short.starts_with('-') {
            let key = flag.split('=').next()?;
            if !long.contains(&key) {
                return None;
            }
            key == flag
        } else {
            separate_value(short, switches, values)?
        };
        args = rest.get(usize::from(separate)..)?;
    }
    Some(args)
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

pub(super) fn command<'a>(name: &str, args: &'a [Word]) -> Option<&'a [Word]> {
    match name {
        "nohup" | "start-job" => operands(args, "", "", &[]),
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

fn tmux(args: &[Word]) -> Option<&[Word]> {
    let (action, rest) = operands(args, "", "LSf", &[])?.split_first()?;
    match action.text.as_str() {
        "new" | "new-session" | "neww" | "new-window" | "splitw" | "split-window" | "send-keys" => {
            operands(rest, "d", "snctexyF", &[])
        }
        _ => None,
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
        "tmux" => tmux(args)?,
        "ssh" => {
            let opts = operands(args, "46AaCfGgKkMNnqsTtVvXxYy", "piloFJLRDbcESW", &[])?;
            opts.get(1..)?
        }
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
    let line = joined(script);
    Some(
        check(bindings.resolve(&line), depth + 1, bindings)
            || (name != "wsl" && launch_args(args, bindings)),
    )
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
            "--bin=naparnik" | "--package=naparnik-cli" | "-p=naparnik-cli"
        )
    });
    target.then(|| needs_approval(after(rest, end + 1).iter().map(|w| w.text.as_str())))
}
