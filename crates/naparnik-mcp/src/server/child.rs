//! Shutdown of a local MCP server.

use std::time::Duration;

use naparnik_core::tool::activity::Activity;
use process_wrap::tokio::ChildWrapper;

use super::EXIT_GRACE;

/// How long to wait for the tree after it is killed.
const KILL_GRACE: Duration = Duration::from_secs(1);

/// A started child process; on drop the whole tree is killed (process group / job object).
pub(crate) struct ChildGuard {
    pub(crate) child: Box<dyn ChildWrapper>,
    _activity: Activity,
    armed: bool,
}

impl ChildGuard {
    pub(crate) fn new(child: Box<dyn ChildWrapper>, activity: Activity) -> Self {
        Self {
            child,
            _activity: activity,
            armed: true,
        }
    }

    #[cfg(unix)]
    pub(super) fn exited(&self) -> Option<bool> {
        use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};

        let id = i32::try_from(self.child.id()?).ok()?;
        let pid = Pid::from_raw(id).filter(|_| id > 1)?;
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        match waitid(WaitId::Pid(pid), options) {
            Ok(status) => Some(status.is_some()),
            Err(rustix::io::Errno::INTR) => Some(false),
            Err(_) => None,
        }
    }

    #[cfg(unix)]
    async fn grace(&self) {
        while self.exited() == Some(false) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn stop_tree(&mut self) {
        if !std::mem::take(&mut self.armed) {
            return;
        }
        #[cfg(unix)]
        if self.exited().is_none() {
            return;
        }
        let _ = self.child.start_kill();
    }

    /// Lets the child exit by itself for a moment (its stdin is closed by then), then kills
    /// whatever is left of its tree.
    pub(super) async fn stop(mut self) {
        #[cfg(unix)]
        let _ = tokio::time::timeout(EXIT_GRACE, self.grace()).await;
        #[cfg(windows)]
        let _ = tokio::time::timeout(EXIT_GRACE, self.child.wait()).await;
        self.stop_tree();
        let _ = tokio::time::timeout(KILL_GRACE, self.child.wait()).await;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.stop_tree();
    }
}
