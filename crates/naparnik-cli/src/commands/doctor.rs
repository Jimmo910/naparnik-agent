//! `naparnik doctor`: settings, key (never its value), server reachability, the rule files and
//! the `.workmate` directories.

use naparnik_core::config::{
    ConfigFile, EnvSource, FoundKey, KEY_HELP, KeyLookupError, PermissionMode,
};
use naparnik_core::permissions::{Confirmations, mode_label};
use naparnik_core::sandbox::CommandSandbox;

use super::budget::limit_line;
use super::doctor_bsl;
use crate::context::Context;
use crate::errors::{EXIT_ERROR, EXIT_OK, describe_api_error_at};
use crate::proxy;
use crate::session;
use crate::text;

pub async fn run(ctx: &Context) -> anyhow::Result<u8> {
    // The MCP servers start while the server is checked; their section comes last.
    let mcp = crate::mcp::spawn(ctx);
    print_settings(ctx, false);
    let sandbox = session::command_sandbox(ctx, &[], Vec::new());
    println!("{}", sandbox.status_line());
    println!("{}", CommandSandbox::PURPOSE);
    if let Some(detail) = sandbox.detail() {
        println!("{detail}");
    }
    let more = sandbox.visible().into_iter().chain(sandbox.problem());
    for line in more.chain(sandbox.readable_warnings()) {
        println!("{line}");
    }
    print_project(ctx);

    let mut ok = check_retention(ctx);
    if let Some(found) = local_key(ctx) {
        let client = ctx.client_with(found)?;
        match client.budget().await {
            Ok(budget) => {
                println!(
                    "{}: {}; {} {}; {} {}",
                    text::DOCTOR_REACHABLE,
                    text::DOCTOR_OK,
                    text::BUDGET_5H,
                    limit_line(budget.limits.sliding_5h.as_ref()),
                    text::BUDGET_WEEK,
                    limit_line(budget.limits.weekly.as_ref()),
                );
            }
            Err(e) => {
                ok = false;
                let reason = describe_api_error_at(&e, client.base_url());
                println!("{}: {reason}", text::DOCTOR_REACHABLE);
            }
        }
    } else {
        ok = false;
        println!("{}: {}", text::DOCTOR_REACHABLE, text::DOCTOR_SKIPPED);
    }
    let mcp = mcp.await?;
    print!("{}", crate::mcp::whole_text(&mcp).await);
    let statuses = mcp.status();
    ok &= !crate::mcp::has_failures(&statuses);
    mcp.shutdown().await;
    Ok(verdict(ok, text::DOCTOR_ALL_GOOD))
}

pub fn run_offline(ctx: &Context) -> u8 {
    print_settings(ctx, true);
    println!("{}", text::DOCTOR_OFFLINE_SANDBOX);
    print_project(ctx);
    let mut ok = check_retention(ctx);
    ok &= local_key(ctx).is_some();
    println!("{}", text::DOCTOR_OFFLINE_SERVER);
    println!("{}", text::DOCTOR_OFFLINE_MCP);
    verdict(ok, text::DOCTOR_LOCAL_GOOD)
}

fn check_retention(ctx: &Context) -> bool {
    if ctx.config.settings.sessions.keep_days != 0
        && let Err(error) = naparnik_core::session::check_journals(&ctx.dirs.data)
    {
        println!(
            "{} {}",
            text::DOCTOR_RETENTION,
            crate::retention::check_detail(&error)
        );
        return false;
    }
    true
}

fn print_settings(ctx: &Context, offline: bool) {
    let settings = &ctx.config.settings;
    // The same line as `naparnik --version`.
    println!("{}", crate::version::line());
    println!("{}: {}", text::ACCOUNT, settings.account);
    println!("{}: {}", text::DOCTOR_CONFIG_DIR, ctx.dirs.config.display());
    println!(
        "{}: {}",
        text::DOCTOR_USER_FILE,
        file_line(&ctx.config.user_file)
    );
    println!(
        "{}: {}",
        text::DOCTOR_PROJECT_FILE,
        file_line(&ctx.config.project_file)
    );
    if !offline {
        println!("{}: {}", text::DOCTOR_SERVER, settings.base_url);
        for line in proxy::doctor_lines(&ctx.env(), &ctx.proxy, &settings.base_url) {
            println!("{line}");
        }
    }
    // The mode a session starts in without `--mode`: confirmations off imply full-auto.
    let confirmations = session::confirmations(false, settings.skip_all_confirmations);
    let mode = if confirmations == Confirmations::SkipAll {
        PermissionMode::FullAuto
    } else {
        settings.mode
    };
    println!("{}: {}", text::DOCTOR_MODE, mode_label(mode, confirmations));
}

fn print_project(ctx: &Context) {
    let onec = naparnik_core::onec::detect(&ctx.config.project_root);
    for line in session::onec_status(&onec) {
        println!("{line}");
    }
    if onec.detection.has_roots() {
        let env = ctx.env();
        let (path, pathext) = (env.var("PATH"), env.var("PATHEXT"));
        for line in doctor_bsl::lines(path.as_deref(), pathext.as_deref()) {
            println!("{line}");
        }
    }
    for line in crate::workmate::doctor_lines(ctx) {
        println!("{line}");
    }
    if !ctx.config.settings.hooks.is_empty() {
        let hooks = crate::hooks::of_session(ctx, "");
        println!("{}", crate::hooks::status_text(&hooks));
    }
}

fn local_key(ctx: &Context) -> Option<FoundKey> {
    match ctx.key() {
        Ok(found) => {
            println!(
                "{}: {} ({})",
                text::DOCTOR_KEY,
                text::DOCTOR_KEY_FOUND,
                found.source
            );
            Some(found)
        }
        Err(KeyLookupError::Missing) => {
            // Give the next step without repeating the general missing-key error.
            println!("{}: {}.", text::DOCTOR_KEY, text::DOCTOR_KEY_NOT_FOUND);
            for line in KEY_HELP {
                println!("  {line}");
            }
            None
        }
        Err(e) => {
            println!("{}: {} - {e}", text::DOCTOR_KEY, text::DOCTOR_KEY_NOT_FOUND);
            None
        }
    }
}

fn verdict(ok: bool, success: &str) -> u8 {
    if ok {
        println!("{success}");
        EXIT_OK
    } else {
        println!("{}", text::DOCTOR_PROBLEMS);
        EXIT_ERROR
    }
}

fn file_line(file: &ConfigFile) -> String {
    let state = if file.found {
        text::DOCTOR_EXISTS
    } else {
        text::DOCTOR_ABSENT
    };
    format!("{} ({state})", file.path.display())
}
