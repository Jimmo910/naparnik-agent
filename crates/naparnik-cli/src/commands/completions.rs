//! `naparnik completions <shell>`: the completion script of a shell, made from the definition of
//! the arguments (`cli.rs`), on stdout.

use clap::{Arg, Command, CommandFactory as _};
use clap_complete::{Shell, generate};
use naparnik_core::config::PermissionMode;

use crate::cli::{Cli, CompletionShell, localized};

const PROGRAM: &str = "naparnik";

pub(super) fn run(shell: CompletionShell) -> anyhow::Result<u8> {
    print!("{}", script(&Cli::command(), shell)?);
    Ok(0)
}

fn script(program: &Command, shell: CompletionShell) -> anyhow::Result<String> {
    let shell = match shell {
        CompletionShell::Bash => Shell::Bash,
        CompletionShell::Zsh => Shell::Zsh,
        CompletionShell::Fish => Shell::Fish,
        CompletionShell::PowerShell => Shell::PowerShell,
    };
    let mut out = Vec::new();
    generate(shell, &mut localized(public(program)), PROGRAM, &mut out);
    Ok(String::from_utf8(out)?)
}

/// The command as `--help` shows it: `clap_complete` offers hidden subcommands and options too,
/// so they are left out here. Only what the scripts use is copied.
fn public(command: &Command) -> Command {
    let copy = Command::new(command.get_name().to_owned())
        .visible_aliases(command.get_visible_aliases().map(str::to_owned))
        .args(
            command
                .get_arguments()
                .filter(|arg| !arg.is_hide_set())
                .cloned()
                .map(with_values),
        )
        .subcommands(
            command
                .get_subcommands()
                .filter(|command| !command.is_hide_set())
                .map(public),
        );
    let copy = match command.get_version() {
        Some(version) => copy.version(version.to_owned()),
        None => copy,
    };
    match command.get_about() {
        Some(about) => copy.about(about.clone()),
        None => copy,
    }
}

/// `--mode` is parsed by the program itself, so clap does not know its values.
fn with_values(arg: Arg) -> Arg {
    if arg.get_id() == "mode" {
        arg.value_parser(PermissionMode::ALL.map(PermissionMode::as_str))
    } else {
        arg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHELLS: [CompletionShell; 4] = [
        CompletionShell::Bash,
        CompletionShell::Zsh,
        CompletionShell::Fish,
        CompletionShell::PowerShell,
    ];

    /// How the script of the shell offers a subcommand of the program.
    fn offer(shell: CompletionShell, name: &str) -> String {
        match shell {
            CompletionShell::Bash => format!("naparnik,{name})"),
            CompletionShell::Zsh => format!("'{name}:"),
            CompletionShell::Fish => format!(" -a \"{name}\""),
            CompletionShell::PowerShell => format!("::new('{name}', "),
        }
    }

    /// How the script of the shell offers a long option.
    fn option(shell: CompletionShell, name: &str) -> String {
        match shell {
            CompletionShell::Fish => format!(" -l {name}"),
            _ => format!("--{name}"),
        }
    }

    #[test]
    fn every_script_offers_the_public_commands_and_options() {
        let program = Cli::command();
        for shell in SHELLS {
            let script = script(&program, shell).unwrap();
            for command in program.get_subcommands().filter(|c| !c.is_hide_set()) {
                let wanted = offer(shell, command.get_name());
                assert!(script.contains(&wanted), "{shell:?}: no {wanted}");
                for arg in command.get_arguments().filter(|a| !a.is_hide_set()) {
                    let Some(long) = arg.get_long() else { continue };
                    let wanted = option(shell, long);
                    assert!(script.contains(&wanted), "{shell:?}: no {wanted}");
                }
            }
            // The values of `--mode`; PowerShell scripts of clap_complete name no values.
            if shell != CompletionShell::PowerShell {
                assert!(script.contains("auto-edit"), "{shell:?}: no modes");
            }
        }
    }

    #[test]
    fn no_script_offers_what_the_help_hides() {
        let program = Command::new("naparnik")
            .subcommand(
                Command::new("shown")
                    .arg(Arg::new("seen").long("seen"))
                    .arg(Arg::new("unseen").long("veiled").hide(true)),
            )
            .subcommand(Command::new("internal").hide(true));
        for shell in SHELLS {
            let script = script(&program, shell).unwrap();
            assert!(script.contains(&offer(shell, "shown")), "{shell:?}");
            assert!(script.contains(&option(shell, "seen")), "{shell:?}");
            assert!(!script.contains("internal"), "{shell:?}");
            assert!(!script.contains("veiled"), "{shell:?}");
        }
        // `--keep` of `exec` is hidden.
        for shell in SHELLS {
            let script = script(&Cli::command(), shell).unwrap();
            assert!(!script.contains(&option(shell, "keep")), "{shell:?}");
        }
    }
}
