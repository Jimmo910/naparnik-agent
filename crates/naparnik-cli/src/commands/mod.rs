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
mod pictures;
mod repl;
mod sandbox;
mod session_admin;
mod sessions;
mod trust;
mod tui;
mod tui_host;

mod project_info;

use crate::cli::{Cli, Command, McpCommand, SandboxCommand, SessionArgs};
use crate::context::Context;
use crate::copy::SessionCopy;
use crate::ui;

/// The dialogue: the TUI on a real terminal, the line REPL otherwise ([`ui::wants_tui`]).
async fn dialogue(cli: &Cli, args: &SessionArgs, start: repl::Start) -> anyhow::Result<u8> {
    if ui::wants_tui(cli) {
        tui::run(cli, args, start).await
    } else {
        repl::run(cli, args, start).await
    }
}

/// Runs the command (the dialogue without one), with `--worktree` in its copy of the project;
/// returns the exit code.
pub async fn run(mut cli: Cli) -> anyhow::Result<u8> {
    // Before the copy: making it takes over Ctrl+C, and then nothing would end the wait for a
    // prompt from stdin.
    let task = match &cli.command {
        Some(Command::Exec(args)) => exec::read_prompt(&args.prompt)?,
        _ => String::new(),
    };
    let copy = SessionCopy::enter(&mut cli).await?;
    let ended = run_command(cli, task).await;
    if let Some(copy) = copy {
        copy.leave().await;
    }
    ended
}

async fn mcp(ctx: &Context, command: &McpCommand) -> anyhow::Result<u8> {
    match command {
        McpCommand::List => crate::mcp::list(ctx).await,
        McpCommand::Login { server, no_browser } => {
            crate::mcp::run_login(ctx, server, !no_browser).await
        }
        McpCommand::Logout { server } => Ok(crate::mcp::run_logout(ctx, server).await),
    }
}

/// `task`: the prompt of `exec`.
async fn run_command(cli: Cli, task: String) -> anyhow::Result<u8> {
    match &cli.command {
        None if cli.continue_session => dialogue(&cli, &cli.session, repl::Start::Continue).await,
        None => dialogue(&cli, &cli.session, repl::Start::New).await,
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
            dialogue(&cli, session, start).await
        }
        Some(Command::Budget) => budget::run(&Context::load(&cli)?).await,
        Some(Command::Login) => login::login(&Context::load(&cli)?).await,
        Some(Command::Logout) => login::logout(&Context::load(&cli)?),
        Some(Command::Doctor { offline: true }) => Ok(doctor::run_offline(&Context::load(&cli)?)),
        Some(Command::Doctor { offline: false }) => doctor::run(&Context::load(&cli)?).await,
        Some(Command::Exec(args)) => exec::run(&cli, args, task).await,
        Some(Command::Mcp(command)) => mcp(&Context::load(&cli)?, command).await,
        Some(Command::Sandbox(SandboxCommand::Clean { path })) => {
            sandbox::clean(&cli, path.as_deref())
        }
        Some(Command::ProjectInfo) => project_info::run(),
        Some(Command::Acp) => acp::run(cli).await,
        Some(Command::Completions { shell }) => completions::run(*shell),
    }
}
