//! The directories of a repository for a git that the program starts after it has checked them
//! ([`crate::git_place`]): git gets them in its environment ([`variables`]), takes the settings, the
//! index and the objects from the checked directories and does not look for the repository again.
//!
//! A git with these variables does not ask whose the repository is (`safe.directory`). So a git without
//! them has to come first: the one that says where the directories are.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use naparnik_core::permissions::shown_root;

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

/// How git begins what it says when it stops.
const STOPPED: &str = "fatal: ";

/// The second is of newer git, about a `.git` file that leads to no repository.
const NOT_A_REPOSITORY: [&str; 2] = [
    "fatal: not a git repository",
    "fatal: gitfile does not point to a valid repository",
];

/// What git writes before and after the directory of a repository that belongs to another user; the
/// second is of git before 2.38.
const OF_ANOTHER_USER: [(&str, &str); 2] = [
    ("fatal: detected dubious ownership in repository at '", "'"),
    ("fatal: unsafe repository ('", "' is owned by someone else)"),
];

/// Why git does not work in a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotRepository,
    /// The repository belongs to another user. The directory is written as `safe.directory` takes it.
    Untrusted(PathBuf),
}

/// The refusal in `stderr` of a git that has looked for the repository of `project` itself, with
/// `LC_ALL=C`. `None`: it has failed for another reason. Only the first line that begins with
/// [`STOPPED`] counts. An owner is the cause only when this is also the first line of `stderr` that
/// is not empty, and it names the root of the repository ([`root_named`]).
pub fn refusal(stderr: &[u8], project: &Path) -> Option<Refusal> {
    let message = String::from_utf8_lossy(stderr);
    let line = message.lines().find(|line| line.starts_with(STOPPED))?;
    if NOT_A_REPOSITORY.iter().any(|it| line.starts_with(it)) {
        return Some(Refusal::NotRepository);
    }
    let mut forms = OF_ANOTHER_USER.iter();
    let (named, after) =
        forms.find_map(|(before, after)| Some((line.strip_prefix(before)?, after)))?;
    let is_first = message.lines().find(|it| !it.is_empty()) == Some(line);
    let directory = named.strip_suffix(after).filter(|_| is_first);
    let directory = directory.and_then(|named| root_named(project, Path::new(named)));
    Some(directory.map_or(Refusal::NotRepository, |it| {
        Refusal::Untrusted(for_safe_directory(&it))
    }))
}

/// The root of the repository of `project` when `named` is that directory: the nearest one with a
/// `.git`, `project` itself or one above it. The canonical path comes from `project`.
fn root_named(project: &Path, named: &Path) -> Option<PathBuf> {
    let project = project.canonicalize().ok()?;
    let mut dirs = project.ancestors();
    let root = dirs.find(|dir| dir.join(".git").symlink_metadata().is_ok())?;
    let named = named.is_absolute().then(|| named.canonicalize().ok())??;
    (named == root).then(|| root.to_path_buf())
}

/// The canonical `directory` as a value of `safe.directory`. On Windows git wants forward slashes, and
/// `%(prefix)/` before a network path: it would look for one that begins with a slash in its own
/// directory.
fn for_safe_directory(directory: &Path) -> PathBuf {
    let shown = shown_root(directory);
    if cfg!(windows) && shown.starts_with('/') {
        format!("%(prefix)/{shown}").into()
    } else {
        shown.into()
    }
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

    /// The directory comes from the project; git only confirms it.
    #[test]
    fn a_refusal_of_the_owner_names_the_root_of_the_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().join("мой проект");
        let (project, beside) = (top.join("src"), tmp.path().join("beside"));
        for dir in [&top.join(".git"), &project, &beside] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let ask = |message: &str| refusal(message.as_bytes(), &project);
        let newer = |named: &str| {
            let first = "fatal: detected dubious ownership in repository at";
            format!("{first} '{named}'\nTo add an exception, call:\n\n\tgit config\n")
        };
        let older = |named: &str| {
            format!("fatal: unsafe repository ('{named}' is owned by someone else)\r\nTo add\r\n")
        };
        let own = top.to_string_lossy();
        let root = shown_root(&top.canonicalize().unwrap());
        let untrusted = Some(Refusal::Untrusted(PathBuf::from(&root)));
        // The project is the root of the repository, or a directory in it.
        for from in [&top, &project] {
            for message in [newer(&own), older(&root), format!("\n{}", newer(&own))] {
                assert_eq!(refusal(message.as_bytes(), from), untrusted, "{message}");
            }
        }
        for message in [
            newer(&tmp.path().to_string_lossy()),
            newer(&project.to_string_lossy()),
            format!("error: x\n{}", newer(&own)),
            format!("warning: x\n{}", older(&own)),
            newer(&beside.to_string_lossy()),
            newer(&tmp.path().join("missing").to_string_lossy()),
            newer(&format!("{own}' or '{own}")),
            newer("."),
            newer("*"),
            newer("a\nb"),
            format!("fatal: not a git repository: x\n{}", older(&own)),
            "fatal: not a git repository (or any of the parent directories): .git\n".to_owned(),
            format!("fatal: gitfile does not point to a valid repository: {own}/.git\n"),
        ] {
            assert_eq!(ask(&message), Some(Refusal::NotRepository), "{message}");
        }
        for message in [
            String::new(),
            format!("fatal: bad config line 1 in file x\n{}", newer(&own)),
            format!("error: {}", older(&own)),
        ] {
            assert_eq!(ask(&message), None, "{message}");
        }
        // A `.git` nearer to the project: what is above it is no longer the root.
        std::fs::write(project.join(".git"), "").unwrap();
        assert_eq!(ask(&newer(&own)), Some(Refusal::NotRepository));
    }

    #[cfg(windows)]
    #[test]
    fn a_directory_is_written_as_git_for_windows_takes_it() {
        for (path, expected) in [
            (r"\\?\C:\work\мой проект", "C:/work/мой проект"),
            (
                r"\\?\UNC\server\share\проект",
                "%(prefix)///server/share/проект",
            ),
        ] {
            let written = for_safe_directory(Path::new(path));
            assert_eq!(written.to_str().unwrap(), expected);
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
