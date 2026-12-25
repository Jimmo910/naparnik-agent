//! Git metadata under the write roots: what in a repository a sandboxed command may
//! not change, because git outside the sandbox (the program's `/diff`, the user's shell prompt,
//! the user's next `git commit`) would run what it names.
//!
//! Inside any `.git` directory: [`GIT_WRITE_DENY`] (`config` and `config.worktree` can name
//! programs: `core.fsmonitor`, `core.hooksPath`, filters, diff drivers; `commondir` moves config
//! and hooks to a directory the command made; `hooks/` are programs; `modules/` and
//! `worktrees/` hold the git directories of submodules and linked worktrees with their own
//! config and hooks; `info/attributes` assigns filters and drivers). The `.git` entry itself may
//! not be created, renamed or removed either (a `.git` file with `gitdir:` is a redirect too).
//!
//! How each backend does it:
//! - Seatbelt (macOS) matches names ([`super::seatbelt`]): the rules hold for every `.git`
//!   anywhere, existing or not, nested repositories included; writing the rest of `.git` (index,
//!   objects, refs) stays allowed, so `git add`, `git commit`, `git stash`, `git branch`,
//!   `git merge` and `git reset` work in the sandbox. A bare repository needs a file named
//!   `HEAD`: none may be written ([`HEAD`]), so a command can neither make a directory
//!   a bare repository nor break `.git/HEAD` to make git look past the `.git`; `objects`, `refs`
//!   and `logs` of a `.git` and the directories below `refs` and `logs` cannot be renamed or
//!   removed ([`GIT_KEEP_DIRS`], [`GIT_KEEP_TREES`]). Git commands that move `HEAD` (`checkout`
//!   of a branch, `switch`, `rebase`, `bisect`) therefore need `unsandboxed`.
//! - bwrap (Linux) can only mount over paths that exist, and a mount point it creates stays in
//!   the user's tree as an empty file or directory (an empty `commondir` would break git
//!   everywhere). So every existing `.git` found by [`git_entries`] is bound read-only as a
//!   whole (it is then also a mount point: renaming or removing it fails), including the
//!   directories named by `gitdir:` and `commondir` inside write roots. A `.git` that is
//!   a symlink refuses the command (the link itself cannot be mounted over).
//!   Git commands that write the repository (`add`,
//!   `commit`, `checkout`) fail in the sandbox on Linux; reading works. Not prevented on Linux:
//!   a new `.git` where there was none, at the project root too, or a directory made a bare
//!   repository (a mount over a missing path would leave an empty `.git` or `HEAD` in the
//!   user's directory, so nothing is mounted there). What closes it: the repository watch
//!   ([`super::bwrap::repo_watch`]) finds a repository a command created or changed whose
//!   settings run programs right after the command, renames it out of git's way (when the
//!   session's commands created it) and tells the user and the model; the program's own git
//!   calls run nothing a repository's config names (`/diff`: hooks, fsmonitor, filters, diff
//!   drivers, submodules off), and the project root is found by the file system alone
//!   (`config::find_project_root`: the nearest directory with a `.git`, git is not run).

use std::fs;
use std::path::{Path, PathBuf};

use super::{SandboxError, ScanLimits, git_config};

/// The name of a git directory (or of a `gitdir:` file).
pub const GIT_DIR: &str = ".git";

/// Entries of every `.git` directory a sandboxed command may not write (create, change, rename,
/// remove), relative to it; a directory with everything in it.
pub const GIT_WRITE_DENY: &[&str] = &[
    "config",
    "config.worktree",
    "commondir",
    "hooks",
    "modules",
    "worktrees",
    "info/attributes",
    // The state of an interrupted rebase, `git am` and cherry-pick/revert sequence;
    // their todo lists hold `exec` lines the user's next `git rebase --continue` would run.
    "rebase-merge",
    "rebase-apply",
    "sequencer",
];

/// The file that makes a directory a repository for git: a directory with a valid `HEAD`, an
/// `objects/` and a `refs/` is taken for a bare repository, with its own `config`
/// beside them, by every git started in it or below it whose `.git` is missing or broken. On
/// macOS no file of this name (any letter case) may be written anywhere, `.git/HEAD` included
/// (so `git checkout` and `git switch` need `unsandboxed`), except [`HEAD_LOG`].
pub const HEAD: &str = "head";

/// The one file named `HEAD` commands may write, relative to a `.git`: the reflog of `HEAD`,
/// which every commit appends to.
pub const HEAD_LOG: &str = "logs/head";

/// Directories of a `.git` that may not be renamed or removed (their contents may change):
/// without `objects` or `refs` git no longer takes the `.git` for a repository and looks at the
/// directory itself as a bare one; `logs` holds [`HEAD_LOG`] (moved out, it would bring a
/// `HEAD` along).
pub const GIT_KEEP_DIRS: &[&str] = &["objects", "refs", "logs"];

/// Directories of a `.git` below which no directory may be renamed or removed: one could carry a
/// `HEAD` file (`refs/remotes/origin/HEAD`, the reflog) out of the `.git`.
pub const GIT_KEEP_TREES: &[&str] = &["refs", "logs"];

/// The existing `.git` entries under `roots` and the directories named by `gitdir:` and
/// `commondir`, canonical, sorted, without duplicates. Symlinks are not followed while
/// walking; a `.git` directory is not entered (it is protected whole). A root inside another
/// root is walked once.
///
/// Past `limits.max_entries` directory entries the result is an error: the caller refuses the
/// sandbox rather than run the command with a repository left writable. So it is for a `.git`
/// that is a symlink ([`SandboxError::GitSymlink`]): bwrap can bind its target but not the
/// link, which a command could replace with a repository of its own.
pub fn git_entries(roots: &[PathBuf], limits: ScanLimits) -> Result<Vec<PathBuf>, SandboxError> {
    let mut found = Vec::new();
    let mut seen = 0usize;
    let mut stack: Vec<PathBuf> = roots
        .iter()
        .filter(|root| {
            !roots
                .iter()
                .any(|other| other != *root && root.starts_with(other))
        })
        .cloned()
        .collect();
    stack.dedup();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > limits.max_entries {
                return Err(SandboxError::TooManyEntries {
                    limit: limits.max_entries,
                });
            }
            let path = entry.path();
            if entry.file_name() == GIT_DIR {
                if entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
                    return Err(SandboxError::GitSymlink(path));
                }
                for target in git_paths(&path) {
                    if !found.contains(&target) {
                        found.push(target);
                    }
                }
            } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The directories under `roots` that hold an entry named `HEAD` (any letter case; not a
/// directory) outside every `.git` (a bare-repository test fixture, which a command
/// could give a `config` of its own, or move to where the user runs git), canonical, sorted.
/// `.git` directories and symlinks are not entered; a root inside another is walked once.
/// Past `limits` the result is an error (the caller refuses the command).
pub fn head_dirs(roots: &[PathBuf], limits: ScanLimits) -> Result<Vec<PathBuf>, SandboxError> {
    let mut found = Vec::new();
    let mut seen = 0usize;
    let mut stack: Vec<PathBuf> = roots
        .iter()
        .filter(|root| !roots.iter().any(|o| o != *root && root.starts_with(o)))
        .cloned()
        .collect();
    stack.dedup();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > limits.max_entries {
                return Err(SandboxError::TooManyEntries {
                    limit: limits.max_entries,
                });
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name();
            if kind.is_dir() {
                if name != GIT_DIR {
                    stack.push(entry.path());
                }
            } else if name.to_string_lossy().eq_ignore_ascii_case(HEAD) && !found.contains(&dir) {
                if found.len() == limits.max_found {
                    return Err(SandboxError::TooManyHeadDirs {
                        limit: limits.max_found,
                    });
                }
                found.push(dir.clone());
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The entry itself, the worktree's own directory and its common directory. Each backend
/// decides which of these paths are in its write roots.
fn git_paths(path: &Path) -> impl Iterator<Item = PathBuf> {
    const PATH_FILE_MAX: u64 = 4096;
    let own = git_config::gitfile_dir(path, PATH_FILE_MAX);
    let common = git_config::common_dir(own.as_deref().unwrap_or(path), PATH_FILE_MAX);
    fs::canonicalize(path).into_iter().chain(own).chain(common)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nested repositories and `gitdir:` files (with the directory one names) are found, `.git`
    /// is not entered, a nested root is walked once, the limit refuses, a `.git` that is a
    /// symlink refuses.
    #[test]
    fn git_entries_are_found_under_the_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let root = base.join("proj");
        for dir in [
            ".git/modules/m/.git-like",
            "sub/.git/hooks",
            "deep/a/b/.git",
            "wt",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::create_dir_all(root.join(".git/x/.git")).unwrap();
        fs::write(root.join("wt/.git"), "gitdir: ../.git/worktrees/w\n").unwrap();
        fs::create_dir_all(base.join("other/.git")).unwrap();
        fs::create_dir_all(root.join("store/sep.git")).unwrap();
        fs::create_dir_all(root.join("sep")).unwrap();
        fs::write(root.join("sep/.git"), "gitdir: ../store/sep.git\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(base.join("other/.git"), root.join("sub2-git")).unwrap();
        let roots = [root.clone(), root.join("sub")];
        let found = git_entries(&roots, ScanLimits::default()).unwrap();
        let mut expected = vec![
            root.join(".git"),
            root.join("deep/a/b/.git"),
            root.join("sep/.git"),
            root.join("store/sep.git"),
            root.join("sub/.git"),
            root.join("wt/.git"),
        ];
        expected.sort();
        assert_eq!(found, expected);
        let limits = ScanLimits {
            max_entries: 3,
            max_found: 10,
        };
        assert_eq!(
            git_entries(&roots, limits),
            Err(SandboxError::TooManyEntries { limit: 3 })
        );
        #[cfg(unix)]
        {
            fs::create_dir_all(root.join("linked")).unwrap();
            std::os::unix::fs::symlink(base.join("other/.git"), root.join("linked/.git")).unwrap();
            assert_eq!(
                git_entries(&roots, ScanLimits::default()),
                Err(SandboxError::GitSymlink(root.join("linked/.git")))
            );
        }
    }

    #[test]
    fn a_submodule_and_its_worktree_share_one_git_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let module = base.join("main/lib");
        let common = base.join("main/.git/modules/lib");
        let own = common.join("worktrees/topic");
        let tree = base.join("topic");
        for dir in [&module, &own, &tree] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(module.join(".git"), "gitdir: ../.git/modules/lib\n").unwrap();
        fs::write(
            tree.join(".git"),
            "gitdir: ../main/.git/modules/lib/worktrees/topic\n",
        )
        .unwrap();
        fs::write(own.join("commondir"), "../..\n").unwrap();

        let scan = |roots: &[PathBuf]| git_entries(roots, ScanLimits::default()).unwrap();
        let mut expected = vec![tree.join(".git"), own, common];
        expected.sort();
        assert_eq!(scan(std::slice::from_ref(&tree)), expected);
        expected.push(module.join(".git"));
        expected.sort();
        assert_eq!(scan(&[module, tree]), expected);
    }

    #[test]
    fn only_one_short_line_naming_a_directory_counts_as_commondir() {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let project = base.join("project");
        let git = project.join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::create_dir(project.join("store")).unwrap();
        fs::write(project.join("file"), "x").unwrap();
        let scan = |text: &str| {
            fs::write(git.join("commondir"), text).unwrap();
            git_entries(std::slice::from_ref(&project), ScanLimits::default()).unwrap()
        };
        for text in [
            "",
            "\n",
            "../missing",
            "../file",
            "../store\n\n",
            "../store\nother",
        ] {
            assert_eq!(scan(text), std::slice::from_ref(&git), "{text:?}");
        }
        let huge = format!("../store{}\n", " ".repeat(8192));
        assert_eq!(scan(&huge), std::slice::from_ref(&git));
        assert_eq!(scan("../store\r\n"), [git, project.join("store")]);
    }

    /// Directories holding an entry named `HEAD` (any case, a file or a symlink) outside
    /// `.git` are found; `.git` and symlinked directories are not entered, a directory named
    /// `HEAD` does not count; past the limit of found directories the walk refuses.
    #[test]
    fn head_dirs_are_found_outside_git() {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let root = base.join("proj");
        for dir in [
            ".git/refs/remotes/o",
            "fixtures/a.git/refs",
            "fixtures/b",
            "fixtures/c/HEAD",
            "elsewhere",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            ".git/HEAD",
            ".git/refs/remotes/o/HEAD",
            "fixtures/a.git/HEAD",
            "fixtures/b/head",
            "elsewhere/HEAD",
        ] {
            fs::write(root.join(file), "ref: refs/heads/main\n").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("elsewhere"), root.join("fixtures/link")).unwrap();
        let roots = [root.join("fixtures"), root.clone()];
        let found = head_dirs(&roots, ScanLimits::default()).unwrap();
        assert_eq!(
            found,
            [
                root.join("elsewhere"),
                root.join("fixtures/a.git"),
                root.join("fixtures/b"),
            ]
        );
        let limits = ScanLimits {
            max_entries: 1_000,
            max_found: 2,
        };
        assert_eq!(
            head_dirs(&roots, limits),
            Err(SandboxError::TooManyHeadDirs { limit: 2 })
        );
    }
}
