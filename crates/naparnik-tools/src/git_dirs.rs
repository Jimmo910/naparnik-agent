//! The directories of a repository for a git that the program starts after it has checked them
//! ([`crate::git_place`]): git gets them in its environment ([`variables`]), takes the settings, the
//! index and the objects from the checked directories and does not look for the repository again.
//!
//! A git with these variables does not ask whose the repository is (`safe.directory`). So a git without
//! them has to come first: the one that says where the directories are.

use std::fs::File;
use std::io;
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

/// The command git advises when it refuses a repository that belongs to another user. The same in every
/// language of git.
const TRUST: &str = "git config --global --add safe.directory ";

/// The directory in that advice, written as git writes it for a shell, when `stderr` is such a refusal.
/// `None` also when the advice is there more than once: then a part of it is the name of a directory.
pub fn untrusted(stderr: &[u8]) -> Option<String> {
    let message = String::from_utf8_lossy(stderr);
    let (_, rest) = message.split_once(TRUST)?;
    let directory = rest.lines().next()?.trim_end();
    (!rest.contains(TRUST)).then(|| directory.to_owned())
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

    /// For the git directory of a copy that the program has just registered, before [`Self::check`]:
    /// git before 2.36 does not carry the file there. Makes it empty when it is missing and the
    /// settings in `listing` make git read it.
    pub fn make_missing(&mut self, listing: &[u8]) -> io::Result<()> {
        let is_read = entries(listing).is_ok_and(|all| all.iter().any(reads_worktree_settings));
        if !self.is_there && is_read {
            make_empty(&self.file)?;
            self.is_there = true;
        }
        Ok(())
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

/// Makes `file` as a new empty one. A file that is there stays as it is; a link or anything else in
/// its place is an error, and nothing is written through it.
fn make_empty(file: &Path) -> io::Result<()> {
    match File::create_new(file) {
        Err(error) if !file.symlink_metadata().is_ok_and(|it| it.is_file()) => Err(error),
        _ => Ok(()),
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

    #[test]
    fn a_refusal_of_the_owner_is_known_by_the_advice_of_git() {
        let refusal = |directory: &str| {
            format!(
                "fatal: detected dubious ownership in repository at '/work/a b'\n\
                 To add an exception for this directory, call:\n\n\t{TRUST}{directory}\n"
            )
        };
        let directory = |message: &str| untrusted(message.as_bytes());
        assert_eq!(directory(&refusal("'/work/a b'")).unwrap(), "'/work/a b'");
        let older = format!("fatal: unsafe repository\n\n\t{TRUST}C:/work\r\n");
        assert_eq!(directory(&older).unwrap(), "C:/work");
        for other in [
            "fatal: not a git repository (or any of the parent directories): .git\n",
            "fatal: not a git repository: /work/safe.directory\n",
            &refusal(&format!("'/work\n\t{TRUST}*'")),
        ] {
            assert_eq!(directory(other), None, "{other}");
        }
    }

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

    /// The file of a new copy is made only when git is to read it, and only where there is none.
    #[test]
    fn a_missing_file_of_a_new_copy_is_made_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.worktree");
        let listing = b"local\0file:config\0extensions.worktreeconfig\ntrue\0";
        let mut of_worktree = WorktreeSettings::of(dir.path());
        of_worktree.make_missing(b"").unwrap();
        assert!(!file.exists());
        of_worktree.make_missing(listing).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"");
        assert_eq!(of_worktree.check(listing), Ok(()));
        std::fs::write(&file, "kept").unwrap();
        make_empty(&file).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_the_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.worktree");
        let target = dir.path().join("elsewhere");
        std::os::unix::fs::symlink(&target, &file).unwrap();
        assert!(make_empty(&file).is_err());
        assert!(!target.exists());
        std::fs::write(&target, "kept").unwrap();
        assert!(make_empty(&file).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"kept");
    }
}
