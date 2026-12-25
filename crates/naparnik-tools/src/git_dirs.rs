//! The directories of a repository for a git that the program starts after it has checked them
//! ([`crate::git_place`]): git gets them in its environment ([`variables`]) and works with the
//! repository that was checked.
//!
//! A git with these variables does not ask whose the repository is (`safe.directory`). So a git without
//! them has to come first: the one that says where the directories are.

use std::path::{Path, PathBuf};

use crate::git_settings::{Entry, SettingsError, entries};

/// The settings of one work tree, in its git directory.
const OF_WORKTREE: &str = "config.worktree";

/// With this setting of the repository git reads [`OF_WORKTREE`] too.
const EXTENSION: &[u8] = b"extensions.worktreeconfig";

/// The values that git takes for "no".
const NO: [&[u8]; 5] = [b"", b"0", b"false", b"no", b"off"];

/// The environment of a git for the repository with these directories. `common_dir` has to be absolute:
/// git may go to the top of the work tree and looks for it from there. `top` always goes with it, for
/// git does not look at `core.worktree` then.
pub fn variables<'a>(
    git_dir: &'a Path,
    common_dir: &'a Path,
    top: &'a Path,
) -> [(&'static str, &'a Path); 3] {
    [
        ("GIT_DIR", git_dir),
        ("GIT_COMMON_DIR", common_dir),
        ("GIT_WORK_TREE", top),
    ]
}

/// Whether the file [`OF_WORKTREE`] of a git directory is there.
pub struct WorktreeSettings {
    file: PathBuf,
    is_there: bool,
}

impl WorktreeSettings {
    /// Looks for the file. That has to come before [`crate::git_place::check`], which looks at the file
    /// itself, and before the list of the settings.
    pub fn of(git_dir: &Path) -> Self {
        let file = git_dir.join(OF_WORKTREE);
        let is_there = file.symlink_metadata().is_ok();
        Self { file, is_there }
    }

    /// Refuses a repository in whose settings `listing`, the output of
    /// [`crate::git_settings::LIST_SETTINGS`], git is told to read the file when it was not there:
    /// nothing is known about its settings.
    pub fn check(self, listing: &[u8]) -> Result<(), SettingsError> {
        if self.is_there || !entries(listing)?.iter().any(reads_worktree_settings) {
            return Ok(());
        }
        Err(SettingsError::NoWorktreeFile(self.file))
    }
}

/// Whether `entry` makes git read [`OF_WORKTREE`]. A key without a value is a "yes".
fn reads_worktree_settings(entry: &Entry<'_>) -> bool {
    let is_no = |value: &[u8]| NO.iter().any(|no| value.eq_ignore_ascii_case(no));
    !entry.of_user() && entry.key() == EXTENSION && !entry.value().is_some_and(is_no)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the repository can tell git to read the file, by any value but a "no".
    #[test]
    fn settings_of_a_work_tree_that_git_would_read_have_to_be_there() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.worktree");
        let key = "extensions.worktreeconfig";
        let entry = |scope: &str, value: &str| format!("{scope}\0file:config\0{key}{value}\0");
        let no = entry("local", "\nfalse");
        let refused = Err(SettingsError::NoWorktreeFile(file.clone()));
        for (listing, expected) in [
            (String::new(), Ok(())),
            (no.clone(), Ok(())),
            (entry("local", "\nOff"), Ok(())),
            (entry("local", "\n"), Ok(())),
            (entry("global", "\ntrue"), Ok(())),
            (entry("command", "\ntrue"), Ok(())),
            (entry("local", ""), refused.clone()),
            (entry("local", "\ntrue"), refused.clone()),
            (entry("local", "\n1"), refused.clone()),
            // The first may be the one in `config`, which alone counts for git.
            (entry("local", "\ntrue") + &no, refused),
        ] {
            let checked = WorktreeSettings::of(dir.path()).check(listing.as_bytes());
            assert_eq!(checked, expected, "{listing:?}");
        }
        std::fs::write(&file, "").unwrap();
        let listing = entry("local", "\ntrue");
        let checked = WorktreeSettings::of(dir.path()).check(listing.as_bytes());
        assert_eq!(checked, Ok(()));
    }
}
