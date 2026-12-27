//! The deletions asked for from `/resume` and not answered yet: the list marks their rows, and
//! the CLI waits for them when the screen is left.

use std::path::{Path, PathBuf};

use naparnik_core::display::sanitize;
use ratatui::text::{Line, Span};

use super::{App, AppEffect};
use crate::host::{HostReply, HostRequest};
use crate::text;

impl App {
    /// `y` to the question of the list.
    pub(super) fn ask_removal(&mut self, path: PathBuf, fx: &mut Vec<AppEffect>) {
        self.removing.push(path.clone());
        fx.push(AppEffect::Host(HostRequest::DeleteSession(path)));
    }

    /// A deleted or archived session: said, and out of the list if that is still open.
    pub(super) fn session_gone(&mut self, path: &Path, note: &str, fx: &mut Vec<AppEffect>) {
        self.removing.retain(|p| p != path);
        self.note_text(note, fx);
        let left = self.resume.as_mut().map(|list| list.remove(path));
        if left == Some(0) {
            self.resume = None;
        }
    }

    /// The session stays: said, and its row is as before.
    pub(super) fn session_kept(&mut self, path: &Path, why: &str, fx: &mut Vec<AppEffect>) {
        self.removing.retain(|p| p != path);
        let style = self.theme.error();
        let said = format!("{}: {why}", text::ERROR);
        // Line by line: what is gone already and what to do stand on lines of their own.
        let lines = sanitize(&said)
            .lines()
            .map(|line| Line::from(Span::styled(line.to_owned(), style)))
            .collect();
        self.history(lines, fx);
    }

    /// A deletion is asked for and not answered.
    pub fn removal_pending(&self) -> bool {
        !self.removing.is_empty()
    }

    /// An answer that came while no screen was running: it goes into the transcript.
    pub(crate) fn removal_answered(&mut self, reply: HostReply) {
        let (path, said) = match reply {
            HostReply::SessionGone { path, note } => (path, note),
            HostReply::SessionKept { path, why } => (path, format!("{}: {why}", text::ERROR)),
            HostReply::SignOutEnded { server, end } => {
                self.signed_out(&server);
                let said = end.unwrap_or_else(|why| format!("{}: {why}", text::ERROR));
                self.append_transcript_text(&said);
                return;
            }
            _ => return,
        };
        self.removing.retain(|p| *p != path);
        self.append_transcript_text(&said);
    }

    /// Gives up the waiting: the journals whose deletion is not confirmed.
    pub(crate) fn take_unconfirmed(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.removing)
    }
}
