//! Follow literal command text piped to an interpreter or saved for a later command.

use std::collections::HashSet;

use super::super::{Command, is_interpreter};
use super::{
    Bindings, Redirect, SHELLS, Word, check, in_arguments, launch_args, normalize, program,
    wrappers,
};

#[derive(Default)]
pub(super) struct Inputs<'a> {
    files: HashSet<&'a str>,
    pub(super) piped: bool,
}

impl<'a> Inputs<'a> {
    pub(super) fn consumed(
        &mut self,
        command: &'a Command,
        words: &'a [Word],
        bindings: &Bindings<'_>,
        depth: usize,
    ) -> bool {
        let input = self.piped
            || command.redirects.iter().any(|(kind, text)| match kind {
                Redirect::Here => check(bindings.resolve(text), depth + 1, bindings),
                Redirect::Read => self.files.contains(local(text)),
                Redirect::Write => false,
            });
        let Some((exe, args, xargs)) = consumer(words, bindings) else {
            return false;
        };
        let path = bindings.program(&exe.raw);
        let name = normalize(path);
        if self.files.contains(local(path))
            || (input && xargs && (path == "{}" || SHELLS.contains(&name.as_str())))
        {
            return true;
        }
        match source(&name, args) {
            Source::Stdin if input => return true,
            Source::File(file) if self.files.contains(local(bindings.resolve(file))) => {
                return true;
            }
            _ => {}
        }
        if let Some(dest) = copy_target(&name, args, bindings) {
            self.files.insert(local(dest));
        }
        // A filter may pass its input on to another stage of this pipeline.
        self.piped = input || emits_script(&name, exe, args, depth, bindings);
        if self.piped {
            for (kind, file) in &command.redirects {
                if *kind == Redirect::Write {
                    self.files.insert(local(file));
                }
            }
            if name == "tee" {
                self.files.extend(args.iter().map(|w| local(&w.raw)));
            }
        }
        false
    }
}

enum Source<'a> {
    Stdin,
    File(&'a str),
    Other,
}

/// Only the interpreter's script operand selects a file to execute.
fn source<'a>(name: &str, args: &'a [Word]) -> Source<'a> {
    if matches!(name, "iex" | "invoke-expression" | "ssh") {
        return Source::Stdin;
    }
    if !is_interpreter(name) && !matches!(name, "pwsh" | "powershell") {
        return Source::Other;
    }
    let shell = SHELLS.contains(&name);
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let arg = word.raw.as_str();
        match arg {
            "-" | "-s" => return Source::Stdin,
            "--" => break,
            "-c" | "-m" | "-e" if !shell => return Source::Other,
            "-o" | "+o" if shell => {
                words.next();
            }
            _ if !arg.starts_with('-') => return Source::File(arg),
            _ if shell && !arg.starts_with("--") && arg.contains('c') => return Source::Other,
            _ if shell && !arg.starts_with("--") && arg.contains('s') => return Source::Stdin,
            _ if arg.eq_ignore_ascii_case("-command") => return Source::Other,
            _ => {}
        }
    }
    words.next().map_or(Source::Stdin, |w| Source::File(&w.raw))
}

fn copy_target<'a>(name: &str, args: &'a [Word], bindings: &Bindings<'_>) -> Option<&'a str> {
    if name == "new-item" {
        let value = |flag: &str| {
            args.windows(2)
                .find(|pair| pair[0].text.eq_ignore_ascii_case(flag))
                .map(|pair| &pair[1])
        };
        if let Some(target) = value("-Target").or_else(|| value("-Value")) {
            let link = value("-Path")
                .or_else(|| value("-Name"))
                .or_else(|| args.first())?;
            return launch_args(std::slice::from_ref(target), bindings).then_some(&link.raw);
        }
    }
    if !matches!(
        name,
        "cp" | "mv" | "install" | "ln" | "copy" | "copy-item" | "move" | "move-item" | "new-item"
    ) {
        return None;
    }
    let (dest, sources) = args.split_last()?;
    launch_args(sources, bindings).then_some(&dest.raw)
}

fn emits_script(
    name: &str,
    exe: &Word,
    args: &[Word],
    depth: usize,
    bindings: &Bindings<'_>,
) -> bool {
    if exe.quoted && args.is_empty() && in_arguments(&exe.raw) {
        return check(&exe.raw, depth + 1, bindings);
    }
    if !matches!(name, "echo" | "printf") {
        return false;
    }
    let text = args
        .iter()
        .skip_while(|w| name == "echo" && w.raw.starts_with('-'))
        .map(|w| bindings.resolve(&w.raw))
        .collect::<Vec<_>>()
        .join(" ")
        .replace("\\n", "\n")
        .replace("\\r", "\r")
        .replace("\\t", "\t");
    if name == "printf" {
        return in_arguments(&text) || launch_args(args, bindings);
    }
    check(&text, depth + 1, bindings)
}

fn consumer<'a>(
    mut words: &'a [Word],
    bindings: &Bindings<'_>,
) -> Option<(&'a Word, &'a [Word], bool)> {
    let mut xargs = false;
    loop {
        let (exe, args) = program(words)?;
        let name = normalize(bindings.program(&exe.raw));
        xargs |= name == "xargs";
        words = match name.as_str() {
            "env" => wrappers::environment(args).ok()?,
            "command" => super::command_args(args)?,
            _ => match wrappers::command(&name, args) {
                Some(inner) => inner,
                None => return Some((exe, args, xargs)),
            },
        };
    }
}

fn local(path: &str) -> &str {
    path.strip_prefix("./")
        .or_else(|| path.strip_prefix(".\\"))
        .unwrap_or(path)
}
