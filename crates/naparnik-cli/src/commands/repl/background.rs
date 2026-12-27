//! Background commands in the line dialogue ([`naparnik_core::background`]).

use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::Repl;
use crate::context::Context;
use crate::session::Session;
use crate::signals;

/// Watches one session for SIGTERM and SIGHUP. Replacing it on a session switch drops `cancel`.
pub(super) struct Watch {
    cancel: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Watch {
    pub(super) fn over(session: &Session, ctx: &Context) -> Self {
        let signal = signals::terminated();
        let (cancel, done) = oneshot::channel();
        let ops = session.handle.ops.clone();
        let background = session.background.clone();
        let servers = std::sync::Arc::downgrade(&session.mcp);
        let sandbox = session.sandbox.clone();
        let renewals = ctx.renewals.clone();
        let task = tokio::spawn(async move {
            let code = tokio::select! {
                biased;
                code = signal => code,
                _ = done => return,
            };
            // The engine owns the foreground command. Both waits are bounded.
            tokio::join!(signals::stop_engine(&ops), background.close());
            // `process::exit` runs no destructors.
            if let Some(servers) = servers.upgrade() {
                servers.kill_now();
            }
            sandbox.close();
            crate::mcp::last_renewals(&renewals, signals::pressed(None)).await;
            std::process::exit(code);
        });
        Self { cancel, task }
    }

    /// EOF or an engine error can follow the signal. Let a shutdown already under way
    /// finish cleanup and set the exit code even when the prompt has returned.
    pub(super) async fn finish(self) {
        drop(self.cancel);
        let _ = self.task.await;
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
