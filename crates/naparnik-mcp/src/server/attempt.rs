//! One attempt to connect: it has the startup timeout, and whoever gives it up earlier (a request whose
//! own time is over, a user who stops it) leaves neither a child process nor a restart that did not count.

use rmcp::model::Tool;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, timeout_at};

use super::{Conn, LISTS_WAIT, Live, Server};
use crate::launch::Problem;
use crate::lists::List;
use crate::oauth::Failure;
use crate::text;

struct Attempt<'a> {
    server: &'a Server,
    conn: &'a mut Conn,
    ended: bool,
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        if matches!(self.conn, Conn::Down { .. }) {
            // This restart counts: whether one is left is worked out anew.
            self.server.mark_down(self.conn);
        } else {
            self.server.kill_child();
        }
    }
}

impl Server {
    /// Connects within the startup timeout. `conn` is the state before the attempt; what comes of an
    /// attempt that ends is up to the caller.
    pub(super) async fn attempt(&self, conn: &mut Conn) -> Result<(Live, List<Tool>), Problem> {
        let mut attempt = Attempt {
            server: self,
            conn,
            ended: false,
        };
        let limit = self.config.startup_timeout;
        let over = sleep(limit).deadline();
        // Keep the large connection future out of every caller up to the line dialogue.
        // In a Windows debug build, reconnecting after `/mcp login` exhausted the main stack.
        let mut connect = Box::pin(self.connect(over));
        let end = timeout_at(over, &mut connect).await;
        attempt.ended = true;
        // Asked while `connect` is still there: a request of the sign-in is no longer under way without it.
        end.unwrap_or_else(|_| Err(self.start_timeout(self.silent_sign_in().as_ref())))
    }

    /// `warnings` with those about the lists, which are waited for no longer than [`LISTS_WAIT`]. An error:
    /// the server has refused a list meanwhile and wants a sign-in.
    pub(super) async fn with_lists(
        &self,
        mut warnings: Vec<String>,
        lists: JoinHandle<Vec<String>>,
    ) -> Result<Vec<String>, String> {
        let of_lists = timeout(LISTS_WAIT, lists).await;
        if self.wants_sign_in() {
            return Err(text::needs_sign_in(self.name()));
        }
        warnings.extend(of_lists.into_iter().flatten().flatten());
        Ok(warnings)
    }

    /// The request of the sign-in that is still without an answer, as a failure.
    pub(crate) fn silent_sign_in(&self) -> Option<Failure> {
        self.renewal.silent()
    }

    /// The startup timeout is over. `silent`: what the start was waiting for, if that was the sign-in: it
    /// may be renewed later.
    pub(crate) fn start_timeout(&self, silent: Option<&Failure>) -> Problem {
        match silent {
            Some(failure) => Problem::not_renewed(self.name(), failure),
            None => Problem::start_timeout(self.config.startup_timeout.as_secs()),
        }
    }
}
