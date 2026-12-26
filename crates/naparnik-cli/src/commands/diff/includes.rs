//! The files that the settings of a repository include, for a `/diff` without a sandbox: the rule of
//! the copies of a repository ([`naparnik_tools::git_include`]).

use std::process::Output;

use naparnik_core::sandbox::SandboxPolicy;
use naparnik_tools::git_include::{Includes, Repository, TIME_LIMIT};
use naparnik_tools::git_place::Mounts;
use naparnik_tools::worktree::Closed;

use super::checked::Checked;
use super::{listing, options_for, refusal, timed_out};

/// The options of `/diff` with those for the included files: the filters and hooks of a file are
/// switched off also when its condition does not hold now. `listed`: the list of `git` with
/// `overrides`, which stay as they are when the repository includes nothing. `policy`: that of the
/// session, which names the directories commands may write with a sandbox. `Err`: the message to
/// print.
pub(super) async fn with_includes(
    git: &Checked<'_>,
    policy: &SandboxPolicy,
    overrides: Vec<String>,
    listed: &Output,
    mounts: Mounts,
) -> Result<Vec<String>, String> {
    let git_dir = git.root.join(".git");
    let listed = listing(listed)?;
    let closed = Closed {
        writable: policy.write_roots.clone(),
        data: policy.data_dir.clone(),
        ..Closed::default()
    };
    let repository = Repository {
        top: git.root,
        common_dir: &git_dir,
        git_dir: &git_dir,
        closed: &closed,
        projects: &[git.root.to_owned()],
        is_copied: false,
    };
    let found = Includes::find(listed, repository, mounts).map_err(|error| refusal(&error))?;
    let Some(mut includes) = found else {
        return Ok(overrides);
    };
    let answered = tokio::time::timeout(TIME_LIMIT, answer(git, &mut includes)).await;
    answered.map_err(|_| timed_out(crate::text::INCLUDE_TIMEOUT, TIME_LIMIT))??;
    let overrides = options_for(&[listed, includes.settings()].concat())?;
    let list = git.settings(&overrides).await?;
    let known = includes.check(listing(&list)?);
    known.map_err(|error| refusal(&error))?;
    Ok(overrides)
}

/// Asks `git` all the questions of `includes`.
async fn answer(git: &Checked<'_>, includes: &mut Includes) -> Result<(), String> {
    while let Some(question) = includes.question() {
        let answer = git.ask(&[], question.iter().map(String::as_str)).await?;
        let taken = includes.answer(listing(&answer)?);
        taken.map_err(|error| refusal(&error))?;
    }
    Ok(())
}
