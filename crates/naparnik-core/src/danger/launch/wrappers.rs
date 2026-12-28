//! Locate the command operand or inline script of a launcher.

use super::{Bindings, Word, after, check, in_arguments, launch_args, needs_approval, resolve};

fn operands<'a>(mut args: &'a [Word], values: &[&str]) -> &'a [Word] {
    while let Some((option, rest)) = args.split_first() {
        let flag = option.text.as_str();
        if flag == "--" {
            return rest;
        }
        if !flag.starts_with('-') || flag == "-" {
            break;
        }
        args = after(rest, usize::from(values.contains(&flag)));
    }
    args
}

pub(super) fn command<'a>(name: &str, args: &'a [Word]) -> Option<&'a [Word]> {
    let values: &[&str] = match name {
        "nohup" | "setsid" | "start-job" => &[],
        "exec" => &["-a"],
        "time" => &["-o", "--output", "-f", "--format"],
        "nice" => &["-n", "--adjustment"],
        "sudo" => &[
            "-u",
            "--user",
            "-g",
            "--group",
            "-h",
            "--host",
            "-D",
            "--chdir",
            "-p",
            "--prompt",
            "-C",
            "--close-from",
            "-r",
            "--role",
            "-t",
            "--type",
            "-T",
            "--command-timeout",
        ],
        "doas" => &["-u", "-C"],
        "pkexec" => &["--user"],
        "wsl" => &["-d", "--distribution", "-u", "--user", "--cd"],
        "start-process" => {
            if let Some(i) = args
                .iter()
                .position(|w| w.text.eq_ignore_ascii_case("-filepath"))
            {
                return Some(&args[i + 1..]);
            }
            &["-WorkingDirectory", "-Verb", "-WindowStyle"]
        }
        "timeout" => {
            let rest = operands(args, &["-s", "-k", "--signal", "--kill-after"]);
            return Some(after(rest, 1));
        }
        "xargs" => &[
            "-I",
            "-L",
            "-n",
            "-P",
            "-s",
            "-E",
            "-d",
            "-a",
            "--max-args",
            "--max-procs",
            "--max-chars",
            "--delimiter",
            "--arg-file",
            "--max-lines",
        ],
        _ => return None,
    };
    Some(operands(args, values))
}

fn inline(args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let Some((head, rest)) = args.split_first() else {
        return false;
    };
    if rest.is_empty() {
        return check(resolve(&head.raw, bindings), depth + 1);
    }
    let line = args
        .iter()
        .map(|w| w.raw.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    check(&line, depth + 1)
}

fn tmux(args: &[Word]) -> Option<&[Word]> {
    let (action, rest) = operands(args, &["-L", "-S", "-f"]).split_first()?;
    matches!(
        action.text.as_str(),
        "new" | "new-session" | "neww" | "new-window" | "splitw" | "split-window"
    )
    .then(|| operands(rest, &["-s", "-n", "-c", "-t", "-e", "-x", "-y", "-F"]))
}

pub(super) fn script(name: &str, args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let script = match name {
        "eval" => args,
        "iex" | "invoke-expression" => operands(args, &[]),
        "tmux" => tmux(args).unwrap_or_default(),
        "ssh" => after(operands(args, &["-p", "-i", "-o", "-l", "-F", "-J"]), 1),
        "cmd" | "pwsh" | "powershell" => {
            let Some(at) = args.iter().position(|w| {
                matches!(
                    w.text.to_ascii_lowercase().as_str(),
                    "-command" | "-c" | "/c" | "/k"
                )
            }) else {
                return launch_args(args);
            };
            &args[at + 1..]
        }
        "node" | "nodejs" | "ruby" | "perl" => return code(args, &["-e", "--eval"]),
        _ if name.starts_with("python") => return code(args, &["-c"]),
        "cargo" => return cargo_run(args),
        "schtasks" => {
            let Some(i) = args.iter().position(|w| w.text.eq_ignore_ascii_case("/tr")) else {
                return false;
            };
            &args[i + 1..]
        }
        "su" | "runas" | "start" => return launch_args(args),
        _ => return false,
    };
    inline(script, depth, bindings)
}

fn code(args: &[Word], flags: &[&str]) -> bool {
    args.windows(2).any(|pair| {
        let script = &pair[1].raw;
        flags.contains(&pair[0].text.as_str())
            && [
                "system",
                "exec",
                "spawn",
                "subprocess",
                "Popen",
                "call",
                "run",
                "popen",
                "`",
            ]
            .iter()
            .any(|call| script.contains(call))
            && in_arguments(script)
    })
}

fn cargo_run(args: &[Word]) -> bool {
    let Some((verb, rest)) = args.split_first() else {
        return false;
    };
    let end = rest
        .iter()
        .position(|w| w.text == "--")
        .unwrap_or(rest.len());
    let target = rest[..end].windows(2).any(|pair| {
        matches!(
            (pair[0].text.as_str(), pair[1].text.as_str()),
            ("--bin", "naparnik") | ("-p" | "--package", "naparnik-cli")
        )
    });
    verb.text == "run"
        && target
        && needs_approval(after(rest, end + 1).iter().map(|w| w.text.as_str()))
}
