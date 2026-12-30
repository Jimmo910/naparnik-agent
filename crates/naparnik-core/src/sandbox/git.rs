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
//!   a symlink refuses the command (the link itself cannot be mounted over), and so does a
//!   `.git` file or `commondir` the program cannot read ([`SandboxError::GitPathFile`]).
//!   Git commands that write the repository (`add`,
//!   `commit`, `checkout`) fail in the sandbox on Linux; reading works. Not prevented on Linux:
//!   a new `.git` where there was none, at the project root too, or a directory made a bare
//!   repository (a mount over a missing path would leave an empty `.git` or `HEAD` in the
//!   user's directory, so nothing is mounted there). What closes it: the repository watch
//!   ([`super::bwrap::repo_watch`]) finds a repository a command created or changed whose
//!   settings run programs right after the command, renames it out of git's way (when the
//!   session's commands created it) and tells the user and the model. The search for existing
//!   `.git` entries and the watch both look in [`super::SandboxPolicy::git_roots`].
//!   The program's own git calls run nothing a repository's config names (`/diff`: hooks,
//!   fsmonitor, filters, diff drivers, submodules off), and the project root is found by the file
//!   system alone (`config::find_project_root`: the nearest directory with a `.git`, git is not run).

use std::fs;
use std::path::{Path, PathBuf};

use super::listing::DirectoryProbe;
use super::{SandboxError, SandboxPolicy, ScanLimits, git_config};

pub(super) mod text;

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
/// link, which a command could replace with a repository of its own. And so it is for a `.git`
/// file or a `commondir` that is not a regular file the program can read, of at most 256 KiB
/// ([`SandboxError::GitPathFile`]). A named common directory must exist.
pub fn git_entries(roots: &[PathBuf], limits: ScanLimits) -> Result<Vec<PathBuf>, SandboxError> {
    git_entries_with(roots, limits, None)
}

pub(super) fn git_entries_with(
    roots: &[PathBuf],
    limits: ScanLimits,
    probe: Option<DirectoryProbe>,
) -> Result<Vec<PathBuf>, SandboxError> {
    let mut found = Vec::new();
    walk(roots, limits, probe, |_, entry, kind, git| {
        if git {
            let path = entry.path();
            if kind.is_symlink() {
                return Err(SandboxError::GitSymlink(path));
            }
            for target in git_paths(&path)? {
                if !found.contains(&target) {
                    found.push(target);
                }
            }
        }
        Ok(())
    })?;
    found.sort();
    Ok(found)
}

/// Start every explicit root once. A parent walk stops at the next root.
fn walk(
    roots: &[PathBuf],
    limits: ScanLimits,
    probe: Option<DirectoryProbe>,
    mut visit: impl FnMut(&Path, &fs::DirEntry, fs::FileType, bool) -> Result<(), SandboxError>,
) -> Result<(), SandboxError> {
    let mut seen = 0usize;
    let mut stack = roots.to_vec();
    stack.sort();
    stack.dedup();
    while let Some(dir) = stack.pop() {
        for entry in super::listing::entries(&dir, probe)? {
            let (entry, kind) = entry?;
            seen += 1;
            if seen > limits.max_entries {
                return Err(SandboxError::TooManyEntries {
                    limit: limits.max_entries,
                });
            }
            let name = entry.file_name();
            let git = name == GIT_DIR || (cfg!(windows) && name.eq_ignore_ascii_case(GIT_DIR));
            visit(&dir, &entry, kind, git)?;
            if kind.is_dir() && !git {
                let path = entry.path();
                if !roots.contains(&path) {
                    stack.push(path);
                }
            }
        }
    }
    Ok(())
}

/// The directories under `roots` that hold an entry named `HEAD` (any letter case; not a
/// directory) outside every `.git` (a bare-repository test fixture, which a command
/// could give a `config` of its own, or move to where the user runs git), canonical, sorted.
/// `.git` directories and symlinks are not entered; a root inside another is walked once.
/// Past `limits` the result is an error (the caller refuses the command).
pub fn head_dirs(roots: &[PathBuf], limits: ScanLimits) -> Result<Vec<PathBuf>, SandboxError> {
    head_dirs_with(roots, limits, None)
}

pub(super) fn head_dirs_with(
    roots: &[PathBuf],
    limits: ScanLimits,
    probe: Option<DirectoryProbe>,
) -> Result<Vec<PathBuf>, SandboxError> {
    profile_dirs(roots, limits, probe, None)
}

/// The same walk supplies Seatbelt with explicit rules for Git directories
/// named by the checkouts, including separate common directories.
pub(super) fn profile_dirs(
    roots: &[PathBuf],
    limits: ScanLimits,
    probe: Option<DirectoryProbe>,
    policy: Option<&SandboxPolicy>,
) -> Result<Vec<PathBuf>, SandboxError> {
    let mut heads = std::collections::BTreeSet::new();
    let mut found = std::collections::BTreeSet::new();
    walk(roots, limits, probe, |dir, entry, kind, git| {
        let name = entry.file_name();
        if !kind.is_dir() && name.eq_ignore_ascii_case(HEAD) {
            heads.insert(dir.to_path_buf());
            if heads.len() > limits.max_found {
                return Err(SandboxError::TooManyHeadDirs {
                    limit: limits.max_found,
                });
            }
        }
        if let Some(policy) = policy
            && (git || name.eq_ignore_ascii_case(GIT_DIR))
        {
            profile_entry(policy, &entry.path(), &mut found)?;
        }
        Ok(())
    })?;
    if let Some(policy) = policy {
        for entry in parent_paths(policy) {
            profile_entry(policy, &entry, &mut found)?;
        }
        for path in linked_dirs(&policy.linked_git)? {
            if needs_rules(policy, &path) {
                found.insert(path);
            }
        }
    }
    heads.extend(found);
    Ok(heads.into_iter().collect())
}

/// Seatbelt protects the link by name. Read its target and resolve a relative
/// `gitdir:` from the checkout where Git found the link.
fn profile_entry(
    policy: &SandboxPolicy,
    entry: &Path,
    found: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<(), SandboxError> {
    let target = if entry.is_symlink() {
        let Ok(path) = fs::canonicalize(entry) else {
            return Ok(());
        };
        Some(path)
    } else {
        None
    };
    for path in git_paths_at(entry, target.as_deref().unwrap_or(entry))? {
        if needs_rules(policy, &path) {
            found.insert(path);
        }
    }
    Ok(())
}

fn needs_rules(policy: &SandboxPolicy, path: &Path) -> bool {
    policy.write_roots.iter().any(|root| path.starts_with(root))
        && !covered_by_git_name(path)
        && path.is_dir()
}

/// Match the same whole path components as Seatbelt's case-insensitive Git rules.
fn covered_by_git_name(path: &Path) -> bool {
    let mut parts = path.iter();
    while let Some(name) = parts.next() {
        if !name.eq_ignore_ascii_case(GIT_DIR) {
            continue;
        }
        if parts.as_path().as_os_str().is_empty() {
            return true;
        }
        if GIT_WRITE_DENY.iter().any(|entry| {
            let mut rest = parts.clone();
            entry
                .split('/')
                .all(|part| rest.next().is_some_and(|s| s.eq_ignore_ascii_case(part)))
        }) {
            return true;
        }
    }
    false
}

/// Git entries above the roots in shared temporary storage. Check only the direct
/// path to each root, leaving the roots themselves to the walk.
fn parent_paths(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let temp = &policy.temp_dir;
    let private = super::bwrap::PRIVATE_DIRS
        .iter()
        .any(|(_, p)| temp == Path::new(p));
    if private || !policy.write_roots.contains(temp) {
        return Vec::new();
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut found = Vec::new();
    for root in &policy.git_roots {
        for dir in root.ancestors().skip(1) {
            if !dir.starts_with(temp) || !seen.insert(dir) {
                break;
            }
            found.push(dir.join(GIT_DIR));
        }
    }
    found
}

/// Bind mounts require a direct entry for each parent, as in the project walk.
pub(super) fn parent_entries(policy: &SandboxPolicy) -> Result<Vec<PathBuf>, SandboxError> {
    let mut found = Vec::new();
    for path in parent_paths(policy) {
        if path.is_symlink() {
            return Err(SandboxError::GitSymlink(path));
        }
        found.extend(git_paths(&path)?);
    }
    Ok(found)
}

/// What the `.git` entries `links` ([`super::SandboxPolicy::linked_git`]) stand for, as
/// [`git_entries`] gives it for the entries it finds. Skip absent or unreadable entries.
/// A path read from `commondir` must name an existing directory.
pub(super) fn linked_dirs(links: &[PathBuf]) -> Result<Vec<PathBuf>, SandboxError> {
    let mut found = Vec::new();
    for link in links {
        match git_paths(link) {
            Ok(paths) => found.extend(paths),
            Err(SandboxError::GitPathFile(_)) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(found)
}

/// The entry itself, the worktree's own directory and its common directory. Each backend
/// decides which of these paths are in its write roots. The sandbox checks that it can read
/// the path files and that the named common directory exists.
fn git_paths(path: &Path) -> Result<impl Iterator<Item = PathBuf>, SandboxError> {
    git_paths_at(path, path)
}

fn git_paths_at(path: &Path, source: &Path) -> Result<impl Iterator<Item = PathBuf>, SandboxError> {
    let own = if source.is_dir() {
        None
    } else {
        git_config::gitfile_dir(path, source)
            .map_err(|_| SandboxError::GitPathFile(path.to_path_buf()))?
    };
    let git = own.as_deref().unwrap_or(source);
    let named = git_config::common_path(git)
        .map_err(|_| SandboxError::GitPathFile(git.join(git_config::COMMON_DIR)))?;
    let common = named.map(|path| checked_directory(git, path)).transpose()?;
    Ok(fs::canonicalize(source)
        .into_iter()
        .chain(own)
        .chain(common))
}

fn checked_directory(git: &Path, path: PathBuf) -> Result<PathBuf, SandboxError> {
    fs::canonicalize(&path)
        .ok()
        .filter(|dir| dir.is_dir())
        .ok_or_else(|| SandboxError::GitCommonDir {
            file: git.join(git_config::COMMON_DIR),
            dir: path,
        })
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

    /// `project/.git` (returned) beside a directory `project/store`.
    fn project_with_store(base: &Path) -> (PathBuf, PathBuf) {
        let project = fs::canonicalize(base).unwrap().join("project");
        let git = project.join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::create_dir(project.join("store")).unwrap();
        (project, git)
    }

    /// The directory git takes from `commondir` is found: all line ends at the end are dropped,
    /// the path ends at a NUL, the length of the file does not matter up to the limit.
    #[test]
    fn commondir_is_read_as_git_reads_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, git) = project_with_store(tmp.path());
        fs::write(project.join("file"), "x").unwrap();
        let scan = |text: &str| {
            fs::write(git.join("commondir"), text).unwrap();
            git_entries(std::slice::from_ref(&project), ScanLimits::default())
        };
        for text in ["", "\n", "\0../store"] {
            assert_eq!(scan(text).unwrap(), std::slice::from_ref(&git), "{text:?}");
        }
        for text in ["../missing", "../file", "../store\nother"] {
            let file = git.join("commondir");
            let dir = git.join(text);
            let error = scan(text).unwrap_err();
            for message in [error.to_string(), error.model()] {
                assert!(message.contains(&file.display().to_string()));
                assert!(message.contains(&dir.display().to_string()));
            }
            assert_eq!(error, SandboxError::GitCommonDir { file, dir });
        }
        let found = [git.clone(), project.join("store")];
        let long = format!("../store{}", "\n".repeat(8192));
        for text in [
            "../store",
            "../store\n",
            "../store\r\n",
            "../store\n\n",
            "../store\n\r\n",
            "../store\0x",
            "../store\0x\n",
            long.as_str(),
        ] {
            assert_eq!(scan(text).unwrap(), found, "{text:?}");
        }
    }

    /// A line end inside the name of the common directory and a space at its end are part of it.
    #[cfg(unix)]
    #[test]
    fn line_ends_and_spaces_in_the_name_in_commondir_count() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, git) = project_with_store(tmp.path());
        let common = project.join("two\nlines ");
        fs::create_dir(&common).unwrap();
        fs::write(git.join("commondir"), "../two\nlines \n").unwrap();
        let found = git_entries(&[project], ScanLimits::default()).unwrap();
        assert_eq!(found, [git, common]);
    }

    /// A `commondir` or a `.git` file past the limit, or a `commondir` that is no regular file,
    /// refuses the command.
    #[test]
    fn a_git_path_file_that_cannot_be_read_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, git) = project_with_store(tmp.path());
        let scan = || git_entries(std::slice::from_ref(&project), ScanLimits::default());
        let refused = |path: &Path| Err(SandboxError::GitPathFile(path.to_path_buf()));
        let ends = "\n".repeat(256 * 1024);
        let commondir = git.join("commondir");

        fs::write(&commondir, format!("../store{ends}")).unwrap();
        assert_eq!(scan(), refused(&commondir));
        fs::rename(&commondir, project.join("long")).unwrap();
        fs::create_dir(&commondir).unwrap();
        assert_eq!(scan(), refused(&commondir));
        fs::rename(&commondir, project.join("directory")).unwrap();
        assert_eq!(scan(), Ok(vec![git]), "control");

        let entry = project.join("store/.git");
        fs::write(&entry, format!("gitdir: ../.git{ends}")).unwrap();
        assert_eq!(scan(), refused(&entry));
    }

    /// The same for a `commondir` that is a symlink or a FIFO; the FIFO is not waited for.
    #[cfg(unix)]
    #[test]
    fn a_commondir_that_is_a_symlink_or_a_fifo_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let (project, git) = project_with_store(tmp.path());
        let commondir = git.join("commondir");
        let refused = Err(SandboxError::GitPathFile(commondir.clone()));
        let scan = || git_entries(std::slice::from_ref(&project), ScanLimits::default());

        fs::write(project.join("path"), "../store\n").unwrap();
        std::os::unix::fs::symlink("../path", &commondir).unwrap();
        assert_eq!(scan(), refused);
        fs::rename(&commondir, project.join("link")).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(&commondir)
            .status();
        assert!(made.unwrap().success());
        assert_eq!(scan(), refused);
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
