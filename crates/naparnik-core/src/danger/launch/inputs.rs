//! Follow literal command text piped to an interpreter or saved for a later command.

use std::collections::HashSet;

use super::super::{Command, is_interpreter};
use super::{
    Bindings, Redirect, SHELLS, Word, check, in_arguments, launch_args, normalize, program,
    shell_script, texts, wrappers,
};

#[derive(Default)]
pub(super) struct Inputs<'a> {
    files: HashSet<&'a str>,
    piped: bool,
}

impl<'a> Inputs<'a> {
    pub(super) fn start_pipeline(&mut self) {
        self.piped = false;
    }

    pub(super) fn consumed(
        &mut self,
        command: &'a Command,
        words: &'a [Word],
        bindings: &Bindings<'_>,
        depth: usize,
    ) -> bool {
        let input = std::mem::take(&mut self.piped)
            || command.redirects.iter().any(|(kind, text)| {
                *kind == Redirect::Here && check(bindings.resolve(text), depth + 1, bindings)
            });
        let Some((exe, args)) = consumer(words, bindings) else {
            return false;
        };
        let path = bindings.program(&exe.raw);
        let name = normalize(path);
        if self.files.contains(local(path)) {
            return true;
        }
        if reads_input(&name)
            && !(SHELLS.contains(&name.as_str()) && shell_script(&texts(args)).is_some())
            && (input || self.reads_file(command, args, bindings))
        {
            return true;
        }
        if matches!(name.as_str(), "cp" | "mv" | "install")
            && let Some((dest, sources)) = args.split_last()
            && launch_args(sources, bindings)
        {
            self.files.insert(local(&dest.raw));
        }
        if (name == "echo"
            && launch_args(args, bindings)
            && check(&expanded(args, bindings), depth + 1, bindings))
            || (name == "printf" && launch_args(args, bindings))
            || (exe.quoted
                && args.is_empty()
                && in_arguments(path)
                && check(path, depth + 1, bindings))
            || (input && matches!(name.as_str(), "cat" | "tee"))
        {
            self.piped = true;
            for (kind, file) in &command.redirects {
                if *kind == Redirect::Write {
                    self.files.insert(local(file));
                }
            }
        }
        if input && name == "tee" {
            self.files.extend(args.iter().map(|w| local(&w.raw)));
        }
        false
    }

    fn reads_file(&self, cmd: &Command, args: &[Word], bindings: &Bindings<'_>) -> bool {
        args.iter()
            .any(|w| self.files.contains(local(bindings.resolve(&w.raw))))
            || cmd
                .redirects
                .iter()
                .any(|(kind, file)| *kind == Redirect::Read && self.files.contains(local(file)))
    }
}

fn expanded(args: &[Word], bindings: &Bindings<'_>) -> String {
    args.iter()
        .map(|w| bindings.resolve(&w.text))
        .collect::<Vec<_>>()
        .join(" ")
}

fn reads_input(name: &str) -> bool {
    is_interpreter(name)
        || matches!(
            name,
            "iex" | "invoke-expression" | "pwsh" | "powershell" | "ssh"
        )
}

fn consumer<'a>(mut words: &'a [Word], bindings: &Bindings<'_>) -> Option<(&'a Word, &'a [Word])> {
    loop {
        let (exe, args) = program(words)?;
        let name = normalize(bindings.program(&exe.raw));
        words = match name.as_str() {
            "env" => wrappers::environment(args).ok()?,
            "command" => super::command_args(args)?,
            _ => match wrappers::command(&name, args) {
                Some(inner) => inner,
                None => return Some((exe, args)),
            },
        };
    }
}

fn local(path: &str) -> &str {
    path.strip_prefix("./").unwrap_or(path)
}
