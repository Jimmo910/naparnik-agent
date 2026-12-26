//! The git of a `/diff` without a sandbox after the check of the repository: it takes the settings,
//! the index and the objects from the directories that were checked and does not look for others
//! ([`naparnik_tools::git_dirs`]).

use std::path::{Path, PathBuf};
use std::process::Output;

use naparnik_tools::git_dirs::{WorktreeSettings, variables};
use naparnik_tools::git_place::Mounts;
use naparnik_tools::git_settings::LIST_SETTINGS;
use tokio::process::Command;

use super::{
    check_common_dir, check_overrides, config_argv, git_command, listing, refusal, settings_list,
};

/// The git directory as git names it itself when it is started beside it.
const GIT_DIR: &str = ".git";

pub(super) struct Checked<'a> {
    git: &'a Path,
    /// Where it is started.
    pub(super) root: &'a Path,
    common_dir: PathBuf,
    /// Another directory than `root` when the repository sets `core.worktree`.
    top: PathBuf,
}

impl<'a> Checked<'a> {
    /// `git` for the project `root` after [`check_common_dir`], and the list of the settings it has with
    /// `overrides`, all of them taken. `Err`: the message to print.
    pub(super) async fn new(
        git: &'a Path,
        root: &'a Path,
        overrides: &[String],
    ) -> Result<(Self, Output, Mounts), String> {
        let common_dir = root.join(GIT_DIR);
        let of_worktree = WorktreeSettings::of(&common_dir);
        let (top, mounts) = check_common_dir(git, root).await?;
        let checked = Self {
            git,
            root,
            common_dir,
            top,
        };
        let listed = checked.settings(overrides).await?;
        let known = of_worktree.check(listing(&listed)?);
        known.map_err(|error| refusal(&error))?;
        Ok((checked, listed, mounts))
    }

    /// The list of the settings with `overrides`, which git has to have taken.
    pub(super) async fn settings(&self, overrides: &[String]) -> Result<Output, String> {
        let listed = self.ask(overrides, LIST_SETTINGS).await?;
        check_overrides(&listed, overrides)?;
        Ok(listed)
    }

    /// What git prints for `args`, a command that lists settings.
    pub(super) async fn ask<'b>(
        &self,
        overrides: &[String],
        args: impl IntoIterator<Item = &'b str>,
    ) -> Result<Output, String> {
        let argv = config_argv(self.git, overrides, args);
        settings_list(self.with_dirs(git_command(&argv, self.root, |_| false))).await
    }

    /// `cmd`, a git started in the project, with the checked directories.
    pub(super) fn with_dirs(&self, mut cmd: Command) -> Command {
        cmd.envs(variables(Path::new(GIT_DIR), &self.common_dir, &self.top));
        cmd
    }
}
