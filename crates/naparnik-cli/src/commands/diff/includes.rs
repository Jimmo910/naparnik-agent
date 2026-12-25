//! The files that the settings of a repository include, for a `/diff` without a sandbox: the rule of
//! the copies of a repository ([`naparnik_tools::git_include`]).

use std::path::Path;
use std::process::Output;

use naparnik_core::sandbox::SandboxPolicy;
use naparnik_tools::git_include::{Includes, Repository, TIME_LIMIT};
use naparnik_tools::git_settings::LIST_SETTINGS;
use naparnik_tools::worktree::Closed;

use super::{
    check_overrides, config_argv, git_command, listing, options_for, refusal, settings_list,
    timed_out,
};

/// The options of `/diff` with those for the included files: the filters and hooks of a file are
/// switched off also when its condition does not hold now. `listed`: the list of a git with
/// `overrides`, which stay as they are when the repository includes nothing. `policy`: that of the
/// session, which names the directories commands may write with a sandbox. `Err`: the message to
/// print.
pub(super) async fn with_includes(
    git: &Path,
    root: &Path,
    policy: &SandboxPolicy,
    overrides: Vec<String>,
    listed: &Output,
) -> Result<Vec<String>, String> {
    let git_dir = root.join(".git");
    let listed = listing(listed)?;
    let closed = Closed {
        writable: policy.write_roots.clone(),
        original: None,
        data: policy.data_dir.clone(),
    };
    let repository = Repository {
        top: root,
        common_dir: &git_dir,
        git_dir: &git_dir,
        closed: &closed,
        projects: &[root.to_owned()],
        is_copied: false,
    };
    let found = Includes::find(listed, repository).map_err(|error| refusal(&error))?;
    let Some(mut includes) = found else {
        return Ok(overrides);
    };
    let answered = tokio::time::timeout(TIME_LIMIT, answer(git, root, &mut includes)).await;
    answered.map_err(|_| timed_out(TIME_LIMIT))??;
    let overrides = options_for(&[listed, includes.settings()].concat())?;
    let list = asked(&config_argv(git, &overrides, LIST_SETTINGS), root).await?;
    check_overrides(&list, &overrides)?;
    let known = includes.check(listing(&list)?);
    known.map_err(|error| refusal(&error))?;
    Ok(overrides)
}

/// Asks `git` all the questions of `includes`.
async fn answer(git: &Path, root: &Path, includes: &mut Includes) -> Result<(), String> {
    while let Some(question) = includes.question() {
        let argv = config_argv(git, &[], question.iter().map(String::as_str));
        let answer = asked(&argv, root).await?;
        let taken = includes.answer(listing(&answer)?);
        taken.map_err(|error| refusal(&error))?;
    }
    Ok(())
}

/// What the command `argv` prints.
async fn asked(argv: &[String], root: &Path) -> Result<Output, String> {
    settings_list(git_command(argv, root, |_| false)).await
}
