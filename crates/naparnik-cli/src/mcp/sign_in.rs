//! Signing in to an MCP server through the browser: `/mcp login` and `/mcp logout` of the dialogue and
//! the TUI, `naparnik mcp login` and `naparnik mcp logout`.

use std::sync::Arc;

use naparnik_core::display::sanitize;
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::tool::LateTools;
use naparnik_mcp::McpManager;

use super::{start_options, text};
use crate::browser;
use crate::context::Context;
use crate::errors::{EXIT_ERROR, EXIT_INTERRUPTED, EXIT_OK};
use crate::signals::Interrupts;
use crate::text as common;

/// Signs in to `server`: `say` gets the text with the address, which the browser opens too if
/// `with_browser`. The tools of the server go to `late`, the running session. Dropping the future
/// gives the sign-in up. Both results are texts for the user.
pub async fn login(
    manager: &McpManager,
    late: Option<&LateTools>,
    server: &str,
    with_browser: bool,
    say: impl FnOnce(String) + Send,
) -> Result<String, String> {
    let opened = |address: &str| {
        let opened = with_browser && browser::open(address);
        let where_to = text::sign_in_address(server, address, opened);
        say(format!("{where_to}\n{}", text::SIGN_IN_WAITS));
    };
    let end = manager.sign_in(server, opened).await;
    let signed_in = end.map_err(|why| of_server(server, &why))?;
    let mut lines = vec![text::signed_in(server, signed_in.tools.len())];
    if let Some(late) = late
        && !signed_in.tools.is_empty()
    {
        late.put(signed_in.tools);
        lines.push(text::SIGNED_IN_SESSION.to_owned());
    }
    for warning in signed_in.warnings {
        lines.push(format!("{}: {warning}", common::WARNING));
    }
    Ok(lines.join("\n"))
}

/// Forgets the sign-in to `server`.
pub async fn logout(manager: &McpManager, server: &str) -> Result<String, String> {
    match manager.sign_out(server).await {
        Ok(true) => Ok(text::signed_out(server)),
        Ok(false) => Ok(text::not_signed_in(server)),
        Err(why) => Err(of_server(server, &why)),
    }
}

/// How a sign-in ends that the user gave up.
pub fn cancelled(server: &str) -> String {
    of_server(server, text::SIGN_IN_CANCELLED)
}

fn of_server(server: &str, why: &str) -> String {
    format!("{}: {why}", sanitize(server))
}

/// The server `name` of the settings alone, not started.
fn only(ctx: &Context, name: &str) -> McpManager {
    let mut servers = ctx.config.settings.mcp_servers.clone();
    servers.retain(|known, _| known.as_str() == name);
    let options = start_options(ctx, Arc::new(CommandSandbox::off()));
    McpManager::prepare(&servers, options, Some(ctx.dirs.mcp_auth_dir()))
}

fn print_end(end: Result<String, String>) -> u8 {
    match end {
        Ok(done) => {
            println!("{done}");
            EXIT_OK
        }
        Err(why) => {
            eprintln!("{}: {why}", common::ERROR);
            EXIT_ERROR
        }
    }
}

/// `naparnik mcp login <server>`.
pub async fn run_login(ctx: &Context, server: &str, with_browser: bool) -> anyhow::Result<u8> {
    let manager = only(ctx, server);
    let mut interrupts = Interrupts::new()?;
    let say = |address: String| println!("{address}");
    let code = tokio::select! {
        end = login(&manager, None, server, with_browser, say) => print_end(end),
        () = interrupts.next() => {
            eprintln!("{}", cancelled(server));
            EXIT_INTERRUPTED
        }
    };
    manager.shutdown().await;
    Ok(code)
}

/// `naparnik mcp logout <server>`.
pub async fn run_logout(ctx: &Context, server: &str) -> u8 {
    print_end(logout(&only(ctx, server), server).await)
}
