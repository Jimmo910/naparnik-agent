//! Directories the user adds to the project ([`crate::protocol::Op::AddDir`]). The path guard of
//! the policy knows them ([`crate::permissions::PermissionPolicy::add_root`]) and the sandbox gets
//! the same ones. They are part of the journal's state line; a resumed session asks before it
//! opens them again, at its first message.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{State, Stop, ToolQuestion};
use crate::config::expand_home;
use crate::permissions::shown_root;
use crate::protocol::{ApprovalKind, Event};
use crate::rules::text;
use crate::sandbox::{self, CommandSandbox, SandboxError};

#[derive(Debug, Default)]
pub(super) struct AddedDirs {
    /// Of the resumed session, not answered about yet.
    pub(super) restore: Vec<PathBuf>,
    /// How many of the added directories the model knows of.
    pub(super) told: usize,
}

/// Adds `dir` to `sandbox` off the async threads: Windows hands out rights to every file in it. `Ok`:
/// why no command would run now ([`CommandSandbox::problem`]), if so.
async fn open_to_commands(
    sandbox: Arc<CommandSandbox>,
    dir: PathBuf,
    home: Option<PathBuf>,
) -> Result<Option<String>, String> {
    let work = move || -> Result<Option<String>, SandboxError> {
        sandbox.add_root(&dir, home.as_deref())?;
        Ok(sandbox.problem())
    };
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

impl State {
    /// For the journal.
    pub(super) fn extra_dirs(&self) -> Vec<PathBuf> {
        let added = self.policy.guard().extra_roots();
        let left = self.dirs.restore.iter().filter(|dir| !added.contains(dir));
        added.iter().chain(left).cloned().collect()
    }

    /// `path` as the user typed it: absolute, from `~` or from the current directory.
    /// It is added for the file tools and for commands, or for neither.
    pub(super) async fn add_dir(&mut self, path: &Path) {
        let home = sandbox::home_dir();
        let dir = expand_home(path, home.as_deref()).unwrap_or_else(|| path.to_path_buf());
        let dir = self.config.cwd.join(dir);
        if let Some(why) = self.config.sandbox.busy_text() {
            self.warn(text::dir_refused(&dir, why));
            return;
        }
        let closed = self.config.sandbox.policy();
        let mut policy = self.policy.clone();
        let real = match policy.add_root(&dir, home.as_deref(), &closed.read_deny) {
            Ok(real) => real,
            Err(why) => return self.warn(text::dir_refused(&dir, &why.to_string())),
        };
        let sandbox = Arc::clone(&self.config.sandbox);
        match open_to_commands(sandbox, real.clone(), home).await {
            Ok(problem) => {
                self.policy = policy;
                self.publish_policy();
                let mut message = text::dir_added(&shown_root(&real));
                if let Some(problem) = problem {
                    message.push('\n');
                    message.push_str(&problem);
                }
                self.emit(Event::Notice { message });
            }
            Err(why) => self.warn(text::dir_refused(&dir, &why)),
        }
    }

    /// Asks whether the directories of the resumed session are opened again. Without anyone to ask
    /// they stay closed, and stay in the journal.
    pub(super) async fn restore_dirs(&mut self) -> Result<(), Stop> {
        let known = self.policy.guard().extra_roots().to_vec();
        self.dirs.restore.retain(|dir| !known.contains(dir));
        if self.dirs.restore.is_empty() {
            return Ok(());
        }
        let shown: Vec<String> = self
            .dirs
            .restore
            .iter()
            .map(|dir| shown_root(dir))
            .collect();
        let shown = shown.join(", ");
        if self.config.non_interactive {
            self.warn(text::dirs_not_restored(&shown));
            return Ok(());
        }
        let question = ToolQuestion {
            reason: Some(text::RESTORE_DIRS.to_owned()),
            ..ToolQuestion::new(ApprovalKind::RestoreDirs, shown)
        };
        let decision = self.ask(None, question).await?;
        let dirs = std::mem::take(&mut self.dirs.restore);
        if decision.allows() {
            for dir in dirs {
                self.add_dir(&dir).await;
            }
        }
        self.sync_state();
        Ok(())
    }
}
