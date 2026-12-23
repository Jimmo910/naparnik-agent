//! Waiting while the loop of the TUI does not run: a line on the ordinary screen while something
//! slow runs before it opens, and the answers about deletions when it is left.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use crossterm::cursor::MoveToColumn;
use crossterm::execute;
use crossterm::style::Print;
use crossterm::terminal::{Clear, ClearType};
use ratatui::text::Line;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::app::App;
use crate::app::lines::truncate;
use crate::host::HostReply;

/// Work shorter than this shows nothing.
const QUIET: Duration = Duration::from_millis(300);

/// Runs `work`; when it takes longer than [`QUIET`], `notice` says what is going on and is wiped at
/// the end. An empty `notice` is never shown.
pub async fn with_notice<T>(notice: &str, work: impl Future<Output = T>) -> T {
    let mut work = std::pin::pin!(work);
    if notice.is_empty() {
        return work.await;
    }
    tokio::select! {
        done = &mut work => return done,
        () = tokio::time::sleep(QUIET) => {}
    }
    // One row: a wrapped line would not be wiped whole.
    let (width, _) = crossterm::terminal::size().unwrap_or((80, 24));
    let line = truncate(Line::from(notice.to_owned()), width.saturating_sub(1));
    let _ = execute!(io::stderr(), Print(line.to_string()));
    let done = work.await;
    let wipe = Clear(ClearType::CurrentLine);
    let _ = execute!(io::stderr(), MoveToColumn(0), wipe, MoveToColumn(0));
    done
}

/// Takes the answers about the deletions asked for from `/resume` for at most `limit`; returns
/// the journals whose deletion is not confirmed.
pub async fn await_removals(
    app: &mut App,
    replies: &mut UnboundedReceiver<HostReply>,
    limit: Duration,
) -> Vec<PathBuf> {
    let answers = async {
        while app.removal_pending() {
            let Some(reply) = replies.recv().await else {
                break;
            };
            app.removal_answered(reply);
        }
    };
    let _ = tokio::time::timeout(limit, answers).await;
    app.take_unconfirmed()
}

/// Columns of the terminal; `None` when it does not say.
pub fn columns() -> Option<u16> {
    let (width, _) = crossterm::terminal::size().ok()?;
    Some(width).filter(|width| *width > 0)
}
