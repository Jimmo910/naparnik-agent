//! Signing in to an MCP server through the browser: `/mcp login` and `/mcp logout` of the dialogue and
//! the TUI, `naparnik mcp login` and `naparnik mcp logout`.

use std::sync::Arc;

use naparnik_core::display::sanitize;
use naparnik_core::sandbox::CommandSandbox;
use naparnik_mcp::{McpManager, SignInError, SignedIn, SignedOut};

use super::{start_options, text};
use crate::browser;
use crate::context::Context;
use crate::errors::{EXIT_ERROR, EXIT_INTERRUPTED, EXIT_OK};
use crate::signals::Interrupts;
use crate::text as common;

/// A sign-in that was not made: what to tell the user.
#[derive(Debug, PartialEq, Eq)]
pub struct NotSignedIn {
    pub why: String,
    /// The user gave it up.
    pub cancelled: bool,
}

/// How a sign-in goes on besides the sign-in itself.
#[derive(Clone, Copy)]
pub struct Way {
    /// The address is opened in the browser, not only shown.
    pub with_browser: bool,
    /// The servers are those of a running session, which gets the tools.
    pub in_session: bool,
}

/// Signs in to `server`: `say` gets the text with the address. When `cancel` ends, the sign-in is given
/// up; one that is stored by then stays, and the text says so.
pub async fn login(
    manager: &McpManager,
    server: &str,
    way: Way,
    mut say: impl FnMut(String) + Send,
    cancel: impl Future<Output = ()> + Send,
) -> Result<String, NotSignedIn> {
    let mut again = false;
    let opened = |address: &str| {
        let opened = way.with_browser && browser::open(address);
        let mut lines = vec![text::sign_in_address(server, address, opened)];
        if std::mem::replace(&mut again, true) {
            lines.insert(0, text::SIGN_IN_AGAIN.to_owned());
        }
        lines.push(text::SIGN_IN_WAITS.to_owned());
        say(lines.join("\n"));
    };
    match manager.sign_in(server, opened, cancel).await {
        Ok(signed_in) => {
            let mut done = signed_in_text(server, signed_in, way.in_session);
            if let Some(warning) = manager.definitions_warning().filter(|_| way.in_session) {
                done.push_str(&format!("\n{}: {warning}", common::WARNING));
            }
            Ok(done)
        }
        Err(SignInError::Cancelled) => Err(NotSignedIn {
            why: of_server(server, text::SIGN_IN_CANCELLED),
            cancelled: true,
        }),
        Err(SignInError::Failed(why)) => Err(NotSignedIn {
            why: of_server(server, &why),
            cancelled: false,
        }),
    }
}

/// What a stored sign-in came to: no tools are promised that are not there.
fn signed_in_text(server: &str, signed_in: SignedIn, in_session: bool) -> String {
    let mut lines = match signed_in.connected {
        Ok(tools) => {
            let mut lines = vec![text::signed_in(server, tools)];
            if in_session && tools > 0 {
                lines.push(text::SIGNED_IN_SESSION.to_owned());
            }
            lines
        }
        Err(why) => vec![text::signed_in_not_connected(server, &why)],
    };
    for warning in signed_in.warnings {
        lines.push(format!("{}: {warning}", common::WARNING));
    }
    lines.join("\n")
}

/// Forgets the sign-in to `server`; ends one that waits for the browser.
pub async fn logout(manager: &McpManager, server: &str) -> Result<String, String> {
    match manager.sign_out(server).await {
        Ok(SignedOut::Removed) => Ok(text::signed_out(server)),
        Ok(SignedOut::Disconnected) => Ok(text::signed_out_before(server)),
        Ok(SignedOut::NothingToDo) => Ok(text::not_signed_in(server)),
        Err(why) => Err(of_server(server, &why)),
    }
}

fn of_server(server: &str, why: &str) -> String {
    format!("{}: {why}", sanitize(server))
}

/// The server `name` of the settings alone, not started.
fn only(ctx: &Context, name: &str) -> McpManager {
    let mut servers = ctx.config.settings.mcp_servers.clone();
    servers.retain(|known, _| known.as_str() == name);
    let options = start_options(ctx, Arc::new(CommandSandbox::off()));
    McpManager::prepare_with_marker(
        &servers,
        options,
        Some(ctx.dirs.mcp_auth_dir()),
        super::marker(ctx, Arc::new(crate::stderr_notice)),
    )
}

/// `naparnik mcp login <server>`.
pub async fn run_login(ctx: &Context, server: &str, with_browser: bool) -> anyhow::Result<u8> {
    let manager = only(ctx, server);
    let mut interrupts = Interrupts::new()?;
    let way = Way {
        with_browser,
        in_session: false,
    };
    let say = |address: String| println!("{address}");
    let end = login(&manager, server, way, say, interrupts.next()).await;
    manager.shutdown().await;
    Ok(match end {
        Ok(done) => {
            println!("{done}");
            EXIT_OK
        }
        Err(end) if end.cancelled => {
            eprintln!("{}", end.why);
            EXIT_INTERRUPTED
        }
        Err(end) => {
            eprintln!("{}: {}", common::ERROR, end.why);
            EXIT_ERROR
        }
    })
}

/// `naparnik mcp logout <server>`.
pub async fn run_logout(ctx: &Context, server: &str) -> u8 {
    match logout(&only(ctx, server), server).await {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A sign-in without a connection says exactly that and promises no tools.
    #[test]
    fn what_a_sign_in_came_to_is_said() {
        let end = |connected| {
            let warnings = vec!["w".to_owned()];
            let signed_in = SignedIn {
                connected,
                warnings,
            };
            signed_in_text("demo", signed_in, true)
        };
        let good = end(Ok(3));
        assert!(good.contains("инструментов: 3") && good.contains(text::SIGNED_IN_SESSION));
        assert!(!end(Ok(0)).contains(text::SIGNED_IN_SESSION));
        let bad = end(Err("why".to_owned()));
        assert!(
            bad.contains("вход сохранён") && bad.contains("why"),
            "{bad}"
        );
        assert!(!bad.contains("инструментов") && !bad.contains(text::SIGNED_IN_SESSION));
        assert!(bad.ends_with(": w"), "{bad}");
    }
}
