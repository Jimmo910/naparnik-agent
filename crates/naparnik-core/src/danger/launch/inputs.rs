//! Follow literal command text piped to an interpreter or saved for a later command.

use std::collections::HashSet;

use super::super::{Command, is_interpreter};
use super::{
    Bindings, Redirect, SHELLS, Word, check, in_arguments, is_naparnik, joined, needs_approval,
    normalize, parse, program, wrappers,
};

#[derive(Default)]
pub(super) struct Inputs<'a> {
    programs: HashSet<&'a str>,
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
            || (self.programs.contains(local(path))
                && (exe.redirect_argument || needs_approval(args)))
            || (input && name == "ssh" && remote_stdin(args, depth, bindings))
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
            self.programs.insert(local(dest));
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
    if matches!(name, "iex" | "invoke-expression") {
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

fn remote_stdin(args: &[Word], depth: usize, bindings: &Bindings<'_>) -> bool {
    let Some(command) = wrappers::ssh_command(args) else {
        return false;
    };
    if command.is_empty() {
        return true;
    }
    let Ok(script) = parse(&joined(command), depth + 1) else {
        return false;
    };
    script
        .pipelines
        .iter()
        .filter_map(|pipe| pipe.first())
        .any(|cmd| {
            consumer(&cmd.words, bindings).is_some_and(|(exe, args, _)| {
                let name = normalize(bindings.program(&exe.raw));
                matches!(source(&name, args), Source::Stdin)
            })
        })
}

fn copy_target<'a>(name: &str, args: &'a [Word], bindings: &Bindings<'_>) -> Option<&'a str> {
    let program = |word: &Word| is_naparnik(&normalize(bindings.resolve(&word.raw)));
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
            return program(target).then_some(&link.raw);
        }
    }
    if !matches!(
        name,
        "cp" | "mv" | "install" | "ln" | "copy" | "copy-item" | "move" | "move-item" | "new-item"
    ) {
        return None;
    }
    let (dest, sources) = args.split_last()?;
    sources.iter().any(program).then_some(&dest.raw)
}

fn emits_script(
    name: &str,
    exe: &Word,
    args: &[Word],
    depth: usize,
    bindings: &Bindings<'_>,
) -> bool {
    if exe.source.starts_with(['\'', '"']) && args.is_empty() && in_arguments(&exe.raw) {
        return check(&exe.raw, depth + 1, bindings);
    }
    if !matches!(name, "echo" | "printf") {
        return false;
    }
    let mut words = args
        .iter()
        .skip_while(|w| name == "echo" && w.raw.starts_with('-'))
        .map(|w| bindings.resolve(&w.raw));
    let runs = |text: &str| {
        check(
            &text
                .replace("\\n", "\n")
                .replace("\\r", "\r")
                .replace("\\t", "\t"),
            depth + 1,
            bindings,
        )
    };
    if name == "echo" {
        return runs(&words.collect::<Vec<_>>().join(" "));
    }
    let Some(format) = words.next() else {
        return false;
    };
    let format = format.replace("%b", "%s");
    if !format.contains("%s") {
        return runs(&format);
    }
    let mut values = words.peekable();
    loop {
        let mut pieces = format.split("%s");
        let mut line = pieces.next().unwrap_or_default().to_owned();
        for piece in pieces {
            line.push_str(values.next().unwrap_or_default());
            line.push_str(piece);
        }
        if runs(&line) {
            return true;
        }
        if values.peek().is_none() {
            return false;
        }
    }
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
