//! `/diff` of the line dialogue: the patch with the untracked files, or `git diff --stat`.

use std::ffi::OsStr;

use naparnik_core::slash::DiffShow;

use super::Repl;
use crate::commands::diff::{self, Refused};
use crate::commands::tui_host::DIFF_TIMEOUT;
use crate::text;

/// Lines of the patch the line dialogue prints.
const PRINTED_LINES: usize = 500;

impl Repl {
    /// `path`: the value of `PATH`, where `git` is looked for. Ctrl+C stops git.
    pub(super) async fn changes(
        &mut self,
        path: Option<&OsStr>,
        show: DiffShow,
    ) -> std::io::Result<()> {
        let of = diff::Project {
            path,
            cwd: &self.ctx.cwd,
            root: &self.ctx.config.project_root,
            sandbox: &self.session.sandbox,
            limit: DIFF_TIMEOUT,
        };
        let git = &mut self.git;
        let shown = async {
            match show {
                DiffShow::Stat => diff::stat(git, &of).await,
                DiffShow::Files => diff::changes(git, &of)
                    .await
                    .map(|changes| diff::printed(&changes, PRINTED_LINES)),
            }
        };
        let shown = tokio::select! {
            shown = shown => shown,
            // Dropping the future stops git, on Windows with all it has started.
            () = self.term.interrupts.next() => return self.term.lines.say(""),
        };
        match shown {
            Ok(shown) => self.term.lines.say(&shown),
            Err(Refused::NotGit) => self.term.lines.say(text::REPL_DIFF_NOT_GIT),
            Err(Refused::Error(message)) => self.term.lines.error(message),
        }
    }
}
