//! The subcommands and the dialogue.

mod acp;
pub mod budget;
mod completions;
mod config_list;
mod diff;
mod doctor;
mod doctor_bsl;
mod exec;
mod login;
mod look;
mod onboarding;
mod repl;
mod sandbox;
mod session_admin;
mod sessions;
mod trust;
mod tui;
mod tui_host;

mod project_info;

use naparnik_core::config::{Dirs, SystemEnv};
use tokio::task::JoinError;

use crate::cli::{Cli, Command, McpCommand, SandboxCommand, SessionArgs};
use crate::context::Context;
use crate::copy::SessionCopy;
use crate::errors::EXIT_INTERRUPTED;
use crate::keypipe::ProgramEnv;
use crate::signals::Interrupts;
use crate::{text, ui};

/// The dialogue: the TUI on a real terminal, the line REPL otherwise ([`ui::wants_tui`]).
async fn dialogue(
    args: SessionArgs,
    cli: Cli,
    start: repl::Start,
    termination: &mut exec::Termination,
) -> anyhow::Result<u8> {
    let fullscreen = ui::wants_tui(&cli);
    let mut interrupts = Interrupts::new()?;
    let Some(loaded) = repl::load(&mut interrupts, cli, args, start).await? else {
        return Ok(EXIT_INTERRUPTED);
    };
    if loaded.needs_login && !onboarding::permit_session(&loaded.ctx).await? {
        return Ok(crate::errors::EXIT_OK);
    }
    if fullscreen {
        tui::run(loaded.ctx, loaded.journal, &loaded.args, interrupts).await
    } else {
        repl::run(
            loaded.ctx,
            loaded.journal,
            &loaded.args,
            interrupts,
            termination,
        )
        .await
    }
}

/// Runs the command (the dialogue without one), with `--worktree` in its copy of the project;
/// returns the exit code. `since` gets the presses of Ctrl+C since the command has ended, if the copy had
/// to be looked at after that.
pub async fn run(mut cli: Cli, since: &mut Option<Interrupts>) -> anyhow::Result<u8> {
    if cli.child_command
        && (matches!(&cli.command, Some(Command::Exec(args)) if !args.attach.is_empty())
            || matches!(
                &cli.command,
                Some(Command::Attachments(
                    crate::cli::AttachmentsCommand::Consent
                ))
            ))
    {
        anyhow::bail!(crate::attachments::text::CHILD_COMMAND);
    }
    // Before the copy: making it takes over Ctrl+C, and then nothing would end the wait for a
    // prompt from stdin.
    let task = match &cli.command {
        Some(Command::Exec(args)) => exec::read_prompt(&args.prompt)?,
        _ => String::new(),
    };
    let copy = SessionCopy::enter(&mut cli).await?;
    let mut termination = exec::Termination::default();
    // On the heap: the main thread has only 1 MB of stack on Windows.
    let ended = Box::pin(run_command(cli, task, &mut termination)).await;
    let mut report = None;
    if let Some(copy) = copy {
        let interrupts = since.insert(Interrupts::new()?);
        let interrupted = async {
            tokio::select! {
                () = interrupts.next() => {}
                _ = termination.wait() => {}
            }
        };
        report = Some(copy.leave(interrupted).await);
    }
    termination.finish().await;
    if let Some(report) = report {
        eprintln!("{report}");
    }
    ended
}

/// Not in [`run_command`], as [`mcp`]: all of a dialogue runs above the frame of that on the main thread,
/// whose stack is small on Windows.
async fn doctor(cli: &Cli) -> anyhow::Result<u8> {
    let ctx = Context::load(cli)?;
    until_interrupted(async move { doctor::run(&ctx).await }).await
}

async fn mcp(cli: &Cli, command: &McpCommand) -> anyhow::Result<u8> {
    let ctx = Context::load(cli)?;
    match command {
        McpCommand::List => until_interrupted(async move { list_servers(&ctx).await }).await,
        McpCommand::Login { server, no_browser } => {
            crate::mcp::run_login(&ctx, server, !no_browser).await
        }
        McpCommand::Logout { server } => Ok(crate::mcp::run_logout(&ctx, server).await),
    }
}

/// Standalone `naparnik mcp list` runs without a line editor.
async fn list_servers(ctx: &Context) -> anyhow::Result<u8> {
    let manager = crate::mcp::spawn(ctx).await?;
    for warning in manager.warnings() {
        eprintln!("{}: {warning}", crate::text::WARNING);
    }
    print!("{}", crate::mcp::whole_text(&manager).await);
    manager.shutdown().await;
    Ok(crate::errors::EXIT_OK)
}

/// Runs a command that starts the MCP servers only to show them. Ctrl+C ends it the way of the others,
/// with the servers stopped, instead of the default action. It runs on a task of its own, so that
/// Ctrl+C also ends it while it works without giving way.
async fn until_interrupted(
    command: impl Future<Output = anyhow::Result<u8>> + Send + 'static,
) -> anyhow::Result<u8> {
    let mut interrupts = Interrupts::new()?;
    let mut running = tokio::spawn(command);
    tokio::select! {
        ended = &mut running => match ended.map_err(JoinError::try_into_panic) {
            Ok(ended) => ended,
            // For `main`, which knows the one of a closed pipe.
            Err(Ok(panic)) => std::panic::resume_unwind(panic),
            Err(Err(cancelled)) => Err(cancelled.into()),
        },
        () = interrupts.next() => {
            running.abort();
            eprintln!("\n{}", text::INTERRUPTED);
            Ok(EXIT_INTERRUPTED)
        }
    }
}

/// `task`: the prompt of `exec`.
async fn run_command(
    cli: Cli,
    task: String,
    termination: &mut exec::Termination,
) -> anyhow::Result<u8> {
    match &cli.command {
        None => {
            let start = if cli.continue_session {
                repl::Start::Continue
            } else {
                repl::Start::New
            };
            dialogue(cli.session.clone(), cli, start, termination).await
        }
        Some(Command::Sessions {
            action: Some(action),
            ..
        }) => session_admin::run(&cli, action).await,
        Some(Command::Sessions { json, archived, .. }) => sessions::run(*json, *archived),
        Some(Command::Resume {
            session_id,
            session,
        }) => {
            let start = match session_id {
                Some(id) => repl::Start::Resume(id.clone()),
                None => repl::Start::Continue,
            };
            dialogue(session.clone(), cli, start, termination).await
        }
        Some(Command::Budget { json }) => budget::run(&Context::load(&cli)?, *json).await,
        Some(Command::Login) => login::login(&Context::load(&cli)?).await,
        Some(Command::Logout) => {
            let env = ProgramEnv {
                piped: &cli.piped_key,
                #[cfg(test)]
                key_reads: None,
            };
            login::logout(&Dirs::system(&SystemEnv)?, &env)
        }
        Some(Command::Doctor { offline: true }) => Ok(doctor::run_offline(&Context::load(&cli)?)),
        Some(Command::Doctor { offline: false }) => Box::pin(doctor(&cli)).await,
        Some(Command::Exec(args)) => exec::run(&cli, args, task, termination).await,
        Some(Command::Attachments(action)) => {
            repl::attachments(&Context::load(&cli)?, *action).await
        }
        Some(Command::Mcp(command)) => Box::pin(mcp(&cli, command)).await,
        Some(Command::Sandbox(SandboxCommand::Clean { path })) => {
            sandbox::clean(&cli, path.as_deref())
        }
        Some(Command::ProjectInfo) => project_info::run(),
        Some(Command::Acp) => acp::run(cli).await,
        Some(Command::Completions { shell }) => completions::run(*shell),
    }
}
