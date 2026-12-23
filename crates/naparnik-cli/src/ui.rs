//! Which front end the dialogue uses: the TUI on a real terminal, the line REPL otherwise.

use std::io::IsTerminal as _;

use crate::cli::Cli;

/// The TUI is used when both stdin and stdout are terminals, `--no-tui` is not given and `TERM`
/// is not `dumb` (an unset `TERM`, as on Windows, does not prevent it).
pub fn use_tui(no_tui: bool, stdin_tty: bool, stdout_tty: bool, term: Option<&str>) -> bool {
    !no_tui && stdin_tty && stdout_tty && term != Some("dumb")
}

/// [`use_tui`] for this process.
pub fn wants_tui(cli: &Cli) -> bool {
    use_tui(
        cli.no_tui,
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
        std::env::var("TERM").ok().as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tui_needs_two_terminals_no_flag_and_a_capable_term() {
        assert!(use_tui(false, true, true, Some("xterm-256color")));
        assert!(use_tui(false, true, true, None));
        assert!(!use_tui(true, true, true, Some("xterm-256color")));
        assert!(!use_tui(false, false, true, Some("xterm")));
        assert!(!use_tui(false, true, false, Some("xterm")));
        assert!(!use_tui(false, true, true, Some("dumb")));
    }
}
