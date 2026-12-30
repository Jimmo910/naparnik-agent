//! Background commands in the line dialogue ([`naparnik_core::background`]).

use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::Repl;
use crate::commands::exec::Termination;
use crate::context::Context;
use crate::session::Session;
use crate::signals;

/// Watches one session for SIGTERM and SIGHUP. Replacing it on a session switch drops `cancel`.
pub(super) struct Watch {
    termination: Termination,
    cancel: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Watch {
    pub(super) fn over(session: &Session, ctx: &Context, termination: &Termination) -> Self {
        let mut signal = termination.clone();
        let (cancel, done) = oneshot::channel();
        let ops = session.handle.ops.clone();
        let background = session.background.clone();
        let agents = session.agents.clone();
        let servers = std::sync::Arc::downgrade(&session.mcp);
        let sandbox = session.sandbox.clone();
        let renewals = ctx.renewals.clone();
        let task = tokio::spawn(async move {
            let code = tokio::select! {
                biased;
                code = signal.wait() => code,
                _ = done => return,
            };
            // Dropping run_agent tells the agent to stop. Its task still owns a
            // place until it finishes cleanup. All three waits share the same limit.
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                naparnik_tui::terminal::line::Mode::restore();
            }
            let _ = tokio::join!(
                signals::stop_engine(&ops),
                background.close(),
                tokio::time::timeout(signals::STOP_TIMEOUT, agents.wait_agents()),
            );
            // `process::exit` runs no destructors.
            if let Some(servers) = servers.upgrade() {
                servers.kill_now();
            }
            sandbox.close();
            crate::mcp::last_renewals(&renewals, signals::pressed(None)).await;
            std::process::exit(code);
        });
        Self {
            termination: termination.clone(),
            cancel,
            task,
        }
    }

    pub(super) fn switch(&mut self, session: &Session, ctx: &Context) {
        *self = Self::over(session, ctx, &self.termination);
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
    pub(super) fn stop_background(&self) -> std::io::Result<()> {
        let notice = self.session.background.stop_notice();
        self.session.background.stop_everything();
        if let Some(notice) = notice {
            self.term.lines.say(&notice)?;
        }
        Ok(())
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
