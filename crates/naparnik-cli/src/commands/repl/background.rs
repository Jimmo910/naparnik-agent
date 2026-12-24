//! Background commands in the line dialogue ([`naparnik_core::background`]).

use tokio::task::JoinHandle;

use super::Repl;
use crate::context::Context;
use crate::session::Session;
use crate::signals;

/// Ends the program after its background commands on SIGTERM and SIGHUP, whose default action would
/// leave them running (Unix). Watches over one session, as long as it lives.
pub(super) struct Watch(JoinHandle<()>);

impl Watch {
    pub(super) fn over(session: &Session, ctx: &Context) -> Self {
        let background = session.background.clone();
        let servers = std::sync::Arc::downgrade(&session.mcp);
        let renewals = ctx.renewals.clone();
        Self(tokio::spawn(async move {
            let code = signals::terminated().await;
            background.close().await;
            // `process::exit` runs no destructors.
            if let Some(servers) = servers.upgrade() {
                servers.kill_now();
            }
            crate::mcp::last_renewals(&renewals, signals::pressed(None)).await;
            std::process::exit(code);
        }))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Repl {
    /// A new conversation knows nothing of the commands: they end.
    pub(super) fn stop_background(&self) {
        if let Some(notice) = self.session.background.stop_notice() {
            println!("{notice}");
        }
        self.session.background.stop_everything();
    }

    /// Prints what came between two turns: that a background command has ended.
    pub(super) fn show_notices(&mut self) -> anyhow::Result<()> {
        while let Ok(event) = self.session.handle.events.try_recv() {
            self.observe(&event);
            self.renderer.event(&event)?;
        }
        Ok(())
    }
}
