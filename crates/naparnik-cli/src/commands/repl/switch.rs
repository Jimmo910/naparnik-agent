//! `/resume` in the line dialogue: the other session takes the place of the current one.

use std::sync::Arc;

use naparnik_core::protocol::Op;

use super::background::Watch;
use super::{Repl, SHUTDOWN_WAIT, loops, typed};
use crate::history;
use crate::session::{self, Source};

impl Repl {
    /// Runs the session of `locked` in place of the current one.
    pub(super) async fn switch(&mut self, locked: history::Locked) -> anyhow::Result<()> {
        let recap = history::recap_text(&locked.journal);
        let mcp = session::Mcp::Reuse(Arc::clone(&self.session.mcp));
        let session =
            session::start(&self.ctx, self.setup, Source::Resume(Box::new(locked)), mcp).await?;
        let old = std::mem::replace(&mut self.session, session);
        if let Some(notice) = old.background.stop_notice() {
            println!("{notice}");
        }
        let _ = old.handle.ops.send(Op::Shutdown);
        old.background.close().await;
        let _ = tokio::time::timeout(SHUTDOWN_WAIT, old.handle.task).await;
        // The old session is closed: another process may open it now.
        drop(old.lock);
        self.mode = self.session.mode;
        self.loops = loops::scheduler(&self.ctx, &self.session);
        self._watch = Watch::over(&self.session, &self.ctx);
        self.conversation = None;
        self.status = None;
        eprint!("{recap}");
        // Typed behind the command, for the session that is closed.
        typed::print_not_sent(&old.handle.queue);
        self.startup().await
    }
}
