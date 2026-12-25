//! The files that the settings of a repository include, for a `/diff` without a sandbox: the rule of
//! the copies of a repository ([`naparnik_tools::git_include`]).

use std::path::{Path, PathBuf};
use std::process::Output;

use naparnik_tools::git_include::Includes;
use naparnik_tools::git_settings::LIST_SETTINGS;

use super::{
    check_overrides, config_argv, git_command, listing, options_for, refusal, settings_list,
};

/// The options of `/diff` with those for the included files: the filters and hooks of a file are
/// switched off also when its condition does not hold now. `listed`: the list of a git with
/// `overrides`, which stay as they are when the repository includes nothing. `writable`: the
/// directories that commands may write in a session with a sandbox. `Err`: the message to print.
pub(super) async fn with_includes(
    git: &Path,
    root: &Path,
    writable: &[PathBuf],
    overrides: Vec<String>,
    listed: &Output,
) -> Result<Vec<String>, String> {
    let git_dir = root.join(".git");
    let listed = listing(listed)?;
    let project = [root.to_owned()];
    let found = Includes::find(listed, root, [&git_dir, &git_dir], writable, &project);
    let Some(mut includes) = found.map_err(|error| refusal(&error))? else {
        return Ok(overrides);
    };
    while let Some(question) = includes.question() {
        let argv = config_argv(git, &[], question.iter().map(String::as_str));
        let answer = asked(&argv, root).await?;
        let taken = includes.answer(listing(&answer)?);
        taken.map_err(|error| refusal(&error))?;
    }
    let overrides = options_for(&[listed, includes.settings()].concat())?;
    let list = asked(&config_argv(git, &overrides, LIST_SETTINGS), root).await?;
    check_overrides(&list, &overrides)?;
    let known = includes.check(listing(&list)?);
    known.map_err(|error| refusal(&error))?;
    Ok(overrides)
}

/// What the command `argv` prints.
async fn asked(argv: &[String], root: &Path) -> Result<Output, String> {
    settings_list(git_command(argv, root, |_| false)).await
}
