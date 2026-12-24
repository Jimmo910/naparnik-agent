//! One attempt to connect: it has the startup timeout, and whoever gives it up earlier (a request whose
//! own time is over, a user who stops it) leaves neither a child process nor a restart that did not count.

use rmcp::model::Tool;

use super::{Conn, Live, Server};
use crate::launch::Problem;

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
    /// Connects within the startup timeout (`None`: it is over). `conn` is the state before the attempt;
    /// what comes of an attempt that ends is up to the caller.
    pub(super) async fn attempt(
        &self,
        conn: &mut Conn,
    ) -> Option<Result<(Live, Vec<Tool>), Problem>> {
        let mut attempt = Attempt {
            server: self,
            conn,
            ended: false,
        };
        let end = tokio::time::timeout(self.config.startup_timeout, self.connect()).await;
        attempt.ended = true;
        end.ok()
    }
}
