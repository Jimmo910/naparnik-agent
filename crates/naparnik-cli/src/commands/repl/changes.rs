//! `/diff` of the line dialogue: the patch with the untracked files, or `git diff --stat`.

use std::ffi::OsStr;

use naparnik_core::slash::DiffShow;

use super::Repl;
use crate::commands::diff::{self, Refused, Show};
use crate::commands::tui_host::DIFF_TIMEOUT;
use crate::text;

/// Lines of the patch the line dialogue prints.
const PRINTED_LINES: usize = 500;

impl Repl {
    /// `path`: the value of `PATH`, where `git` is looked for. Ctrl+C stops git.
    pub(super) async fn changes(&mut self, path: Option<&OsStr>, show: DiffShow) {
        match show {
            DiffShow::Stat => self.diff_stat(path).await,
            DiffShow::Files => self.diff_files(path).await,
        }
    }

    async fn diff_stat(&mut self, path: Option<&OsStr>) {
        let root = &self.ctx.config.project_root;
        let sandbox = &self.session.sandbox;
        let git = &mut self.git;
        let start = diff::start(git, path, &self.ctx.cwd, root, sandbox, Show::Stat);
        let mut cmd = match start.await {
            diff::Start::Run(cmd) => cmd,
            diff::Start::NotGit => return println!("{}", text::REPL_DIFF_NOT_GIT),
            diff::Start::Error(message) => return eprintln!("{}: {message}", text::ERROR),
        };
        let run = cmd.output();
        tokio::pin!(run);
        let output = tokio::select! {
            output = &mut run => output,
            // Dropping the future kills git (`kill_on_drop`).
            () = self.term.interrupts.next() => {
                println!();
                return;
            }
        };
        match output {
            Ok(output) => println!("{}", diff::diff_text(&output)),
            Err(e) => eprintln!("{}: {}: {e}", text::ERROR, text::REPL_DIFF_RUN_FAILED),
        }
    }

    async fn diff_files(&mut self, path: Option<&OsStr>) {
        let of = diff::Project {
            path,
            cwd: &self.ctx.cwd,
            root: &self.ctx.config.project_root,
            sandbox: &self.session.sandbox,
            limit: DIFF_TIMEOUT,
        };
        let changes = tokio::select! {
            changes = diff::changes(&mut self.git, &of) => changes,
            () = self.term.interrupts.next() => {
                println!();
                return;
            }
        };
        match changes {
            Ok(changes) => println!("{}", diff::printed(&changes, PRINTED_LINES)),
            Err(Refused::NotGit) => println!("{}", text::REPL_DIFF_NOT_GIT),
            Err(Refused::Error(message)) => eprintln!("{}: {message}", text::ERROR),
        }
    }
}
