//! Russian help of the command line. clap adds `--help`, `--version` and the command `help` with
//! English texts of its own, and writes English headings. So the definition is built first, with
//! all of that in it, and then every command gets our texts: a new one cannot be left out.

use std::io::Write as _;

use clap::{Arg, Command};

pub(super) mod text;

/// `command` as it is parsed, shown by `--help` and offered by the completion scripts.
pub fn localized(mut command: Command) -> Command {
    command.build();
    translate(command)
}

/// Our texts in a built command and in every command under it.
fn translate(command: Command) -> Command {
    // clap's own command: none of ours has this name.
    let command = if command.get_name() == "help" {
        command.about(text::HELP_COMMAND)
    } else {
        command
    };
    let style = command.get_styles().get_usage();
    let template = format!(
        "{{before-help}}{{about-with-newline}}\n{style}{}{style:#} {{usage}}\n\n\
         {{all-args}}{{after-help}}",
        text::USAGE
    );
    command
        .help_template(template)
        .subcommand_help_heading(text::COMMANDS)
        .subcommand_value_name(text::VALUE_COMMAND)
        .mut_args(translate_arg)
        .mut_subcommands(translate)
}

/// Every argument goes under a Russian heading; `--help` and `--version` get Russian help.
fn translate_arg(arg: Arg) -> Arg {
    let heading = if arg.is_positional() {
        text::ARGUMENTS
    } else {
        text::OPTIONS
    };
    let id = arg.get_id().clone();
    let arg = match id.as_str() {
        "help" => arg.help(text::HELP_FLAG).long_help(None::<&str>),
        "version" => arg.help(text::VERSION_FLAG),
        _ => arg,
    };
    arg.help_heading(heading)
}

/// Says what is wrong with the command line and exits with clap's code. clap has no Russian
/// messages: ours is the first line and its own text follows. Help and the version, which come
/// the same way, are printed as they are.
pub fn exit(error: &clap::Error) -> ! {
    if let Some(line) = text::usage_error(error.kind()) {
        // Not eprintln!: stderr may be closed.
        let _ = writeln!(std::io::stderr(), "{line}");
    }
    error.exit()
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory as _, Parser as _};

    use super::*;
    use crate::cli::Cli;

    /// The words clap puts on a help page by itself.
    const ENGLISH: [&str; 8] = [
        "Print help",
        "Print version",
        "Print this message",
        "Usage:",
        "Commands:",
        "Arguments:",
        "Options:",
        "COMMAND",
    ];

    /// The help page of the command and of every command under it.
    fn pages(command: &Command) -> Vec<String> {
        let mut all = vec![command.clone().render_long_help().to_string()];
        all.extend(command.get_subcommands().flat_map(pages));
        all
    }

    #[test]
    fn no_help_page_has_the_words_of_the_library() {
        let all = pages(&Cli::definition());
        assert!(all.len() > Cli::command().get_subcommands().count());
        for page in &all {
            for word in ENGLISH {
                assert!(!page.contains(word), "{word}: {page}");
            }
        }
        let program = &all[0];
        for ours in [
            text::HELP_FLAG,
            text::VERSION_FLAG,
            text::HELP_COMMAND,
            text::USAGE,
            text::OPTIONS,
        ] {
            assert!(program.contains(ours), "{ours}: {program}");
        }
    }

    /// The definition that is built before parsing reads a command line as the derived one does.
    #[test]
    fn the_built_definition_reads_as_the_derived_one() {
        for args in [
            &["naparnik"][..],
            &["naparnik", "--mode", "plan", "--add-dir", "a", "--no-tui"],
            &["naparnik", "exec", "--add-dir", "b", "q", "--base-url", "u"],
            &["naparnik", "resume", "id1", "--yolo", "--worktree"],
            &["naparnik", "sessions", "delete", "x", "--yes"],
            &["naparnik", "mcp", "login", "demo", "--no-browser"],
            &["naparnik", "sandbox", "clean"],
            &["naparnik", "completions", "zsh"],
        ] {
            let built = Cli::read(args).unwrap();
            let derived = Cli::try_parse_from(args).unwrap();
            assert_eq!(format!("{built:?}"), format!("{derived:?}"), "{args:?}");
        }
    }
}
