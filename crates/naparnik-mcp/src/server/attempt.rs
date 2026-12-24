//! One attempt to connect: it has the startup timeout, and whoever gives it up earlier (a request whose
//! own time is over, a user who stops it) leaves neither a child process nor a restart that did not count.

use std::pin::pin;

use rmcp::model::Tool;
use tokio::time::{sleep, timeout_at};

use super::{Conn, Live, Server};
use crate::launch::Problem;
use crate::lists::List;
use crate::oauth::Cause;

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
        let mut connect = pin!(self.connect(over));
        let end = timeout_at(over, &mut connect).await;
        attempt.ended = true;
        // Asked while `connect` is still there: a refresh is no longer under way without it.
        end.unwrap_or_else(|_| {
            Err(if self.renewal.is_under_way() {
                Problem::not_renewed(self.name(), &Cause::Silent)
            } else {
                Problem::start_timeout(limit.as_secs())
            })
        })
    }
}
