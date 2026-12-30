//! `naparnik` - Naparnik Agent, a terminal coding agent.

// The program is the one crate that prints; the libraries deny both lints (root Cargo.toml).
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the program talks to the terminal"
)]

mod agents;
mod ancestry;
pub mod attachments;
mod browser;
mod cli;
mod clipboard;
mod commands;
mod context;
mod copy;
mod errors;
mod fds;
mod field;
mod history;
mod hooks;
mod journal_commands;
mod keypipe;
mod mcp;
mod patch_text;
mod pipe;
mod proxy;
mod render;
mod retention;
mod rewind;
mod session;
mod signals;
mod status;
mod text;
mod ui;
mod version;
#[cfg(test)]
mod version_format;
mod workmate;

use std::io::Write as _;
use std::panic::AssertUnwindSafe;
use std::process::ExitCode;

/// How long the exit waits for blocking tasks still running after the command finished.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

/// Startup notices outside the line editor.
fn stderr_notice(message: &str) -> bool {
    writeln!(std::io::stderr(), "{message}").is_ok()
}

fn main() -> ExitCode {
    // Session locks are OS locks: the OS releases them when the process ends, also by a panic
    // or a signal, so no panic hook is needed for them.
    pipe::quiet_closed_pipe_panics();
    // The start for one command of the Linux sandbox: before the arguments, the key and the
    // settings are looked at.
    #[cfg(target_os = "linux")]
    if let Some(code) = naparnik_tools::command::landlock::child_main() {
        return ExitCode::from(code);
    }
    // The start for one command of the Windows sandbox: before the arguments, the key and the
    // settings are looked at.
    #[cfg(windows)]
    if let Some(code) = naparnik_tools::command::child_main() {
        std::process::exit(code);
    }
    let mut cli = cli::Cli::read(std::env::args_os()).unwrap_or_else(|e| cli::exit(&e));
    if let Err(e) = cli.check() {
        cli::exit(&e);
    }
    // With the key in `NAPARNIK_API_KEY` the program restarts itself here without the
    // variable (before the runtime and any thread) and takes the key from a pipe.
    let (piped_key, warning) = keypipe::start();
    if let Some(warning) = warning {
        eprintln!("{}: {warning}", text::WARNING);
    }
    cli.piped_key = piped_key;
    // Descriptors inherited from the parent (all but stdin, stdout and stderr; the key pipe is
    // closed by now) are closed before anything can pass them on to a child (`fds`).
    fds::close_inherited();
    cli.child_command = ancestry::child_command();
    if naparnik_tools::command::Activity::start().error().is_some() {
        ancestry::report(&cli.marker_warning, stderr_notice);
    }
    cli.proxy = std::sync::Arc::new(proxy::choose(&cli));
    let renewals = cli.renewals.clone();
    let budget_writes = cli.budget_writes.clone();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("{}: {e}", text::ERROR);
            return ExitCode::from(errors::EXIT_ERROR);
        }
    };
    // A print to a closed stdout or stderr panics (see `pipe`): the command ends there, quietly.
    let mut since = None;
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        runtime.block_on(commands::run(cli, &mut since))
    }));
    // However the command has ended, also interrupted while its MCP servers were starting.
    let last = mcp::last_renewals(&renewals, signals::pressed(since));
    let in_time = runtime.block_on(last);
    let code = match outcome {
        Ok(Ok(_)) if !in_time => ExitCode::from(errors::EXIT_INTERRUPTED),
        Ok(Ok(code)) => ExitCode::from(code),
        Ok(Err(err)) => {
            // Not eprintln!: stderr may be closed too.
            let _ = writeln!(
                std::io::stderr(),
                "{}: {}",
                text::ERROR,
                errors::render(&err)
            );
            ExitCode::from(errors::EXIT_ERROR)
        }
        Err(payload) if pipe::is_closed_pipe(payload.as_ref()) => {
            ExitCode::from(errors::EXIT_ERROR)
        }
        Err(payload) => std::panic::resume_unwind(payload),
    };
    // Keep the runtime alive for queued budget writes, even after an immediate /quit.
    runtime.block_on(async {
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, budget_writes.wait()).await;
    });
    // Dropping the runtime would wait for every blocking task (a retention read of a slow
    // disk); the run has already waited for retention up to its cap.
    runtime.shutdown_timeout(SHUTDOWN_GRACE);
    code
}
