//! `/rename`, `/copy` and the answer to `/fork`.

use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::Op;
use naparnik_core::slash::{COPY_USAGE, CopyWhat, RENAME_USAGE};

use super::{App, AppEffect};
use crate::host::{Copied, HostRequest, ResumeEntry};
use crate::text;

impl App {
    pub(super) fn rename_command(&mut self, title: String, fx: &mut Vec<AppEffect>) {
        if title.is_empty() {
            self.note(RENAME_USAGE, self.theme.warning(), fx);
        } else {
            // The engine tells how it went.
            fx.push(AppEffect::SendOp(Op::Rename { title }));
        }
    }

    pub(super) fn copy_command(&mut self, what: Option<CopyWhat>, fx: &mut Vec<AppEffect>) {
        match what {
            Some(what) => fx.push(AppEffect::Host(HostRequest::CopyLast(what))),
            None => self.note(COPY_USAGE, self.theme.warning(), fx),
        }
    }

    /// `/copy` is done: the word goes to the status line, the warning about the text stays in
    /// the history. Nothing to warn about when nothing took the text.
    pub(super) fn copied_last(
        &mut self,
        copied: Copied,
        warning: Option<&str>,
        fx: &mut Vec<AppEffect>,
    ) {
        let taken = !matches!(copied, Copied::Failed(_));
        self.copied(copied, fx);
        if let Some(warning) = warning.filter(|_| taken) {
            self.note(warning, self.theme.warning(), fx);
        }
    }

    /// The branch of `/fork` is there: say so and switch to it.
    pub(super) fn forked(&mut self, entry: ResumeEntry, note: &str, fx: &mut Vec<AppEffect>) {
        // Asked for before a turn began: switching sessions under a turn is not offered.
        if self.turn.is_some() {
            self.note(text::BUSY, self.theme.dim(), fx);
            return;
        }
        self.note_text(note, fx);
        self.fork_mode = Some(self.status.mode);
        self.resume_session(entry, fx);
    }

    /// The permission mode the branch of a `/fork` starts in (the one it was made in); `None`
    /// when the switch is not to a new branch.
    pub fn take_fork_mode(&mut self) -> Option<PermissionMode> {
        self.fork_mode.take()
    }
}
