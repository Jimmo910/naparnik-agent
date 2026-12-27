//! `/resume` in the line dialogue: the other session takes the place of the current one.

use std::sync::Arc;

use super::background::Watch;
use super::{Repl, loops, typed};
use crate::history;
use crate::session::{self, Source};

impl Repl {
    /// Runs the session of `locked` in place of the current one.
    pub(super) async fn switch(&mut self, locked: history::Locked) -> anyhow::Result<()> {
        let recap = history::recap_text(&locked.journal);
        let mcp = session::Mcp::Reuse(Arc::clone(&self.session.mcp));
        let session =
            session::start(&self.ctx, self.setup, Source::Resume(Box::new(locked)), mcp).await?;
        if let Some(notice) = self.session.background.stop_notice() {
            println!("{notice}");
        }
        self.session
            .leave(|event| {
                let _ = self.renderer.event(event);
            })
            .await;
        let old = std::mem::replace(&mut self.session, session);
        // The old session is closed: another process may open it now.
        drop(old.lock);
        self.mode = self.session.mode;
        self.loops = loops::scheduler(&self.ctx, &self.session);
        self._watch = Watch::over(&self.session, &self.ctx);
        self.conversation = None;
        self.status = None;
        eprint!("{}", self.session.terminal_recap(recap));
        // Typed behind the command, for the session that is closed.
        typed::print_not_sent(&old.handle.queue);
        self.startup().await
    }
}
