//! Where the settings of a repository may lie. The program looks at them before it starts git with them
//! (`/diff` without a sandbox, the copies of a repository), so they must lie where nobody but the user
//! changes them in between: in `.git`, or outside of everything that commands may write. On a network
//! drive the project must be there too. Included files have to be outside ([`outside`]).

#[cfg(any(target_os = "linux", test))]
mod linux;
pub(crate) mod outside;

use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf, Prefix};

use naparnik_core::sandbox::bwrap::PRIVATE_DIRS;

use crate::git_settings::SettingsError;

const GIT: &str = ".git";

/// The file in a git directory that names the common one.
const COMMON: &str = "commondir";

/// The directories in a `.git` that have settings of their own. Commands cannot write there.
const INNER: [&str; 2] = ["modules", "worktrees"];

/// The mounts for one check, passed on to [`crate::git_include::Includes::find`].
#[derive(Debug)]
pub struct Mounts {
    #[cfg(target_os = "linux")]
    table: linux::Table,
}

impl Mounts {
    pub(crate) fn read() -> Self {
        Self {
            #[cfg(target_os = "linux")]
            table: fs::File::open(naparnik_core::sandbox::bwrap::mountinfo::MOUNTINFO)
                .map(linux::Table::read)
                .unwrap_or_default(),
        }
    }

    #[cfg(target_os = "linux")]
    fn check_disk(
        &self,
        path: &Path,
        projects: &[PathBuf],
        through: bool,
    ) -> Result<(), SettingsError> {
        self.table.check(path, projects, through)
    }

    #[cfg(target_os = "macos")]
    fn near(&self, path: &Path, projects: &[PathBuf]) -> bool {
        use rustix::fs::statfs;

        // Darwin's <sys/mount.h>.
        const MNT_LOCAL: u32 = 0x0000_1000;
        let Ok(here) = statfs(path) else {
            return false;
        };
        here.f_flags & MNT_LOCAL != 0
            || projects
                .iter()
                .any(|project| statfs(project).is_ok_and(|own| own.f_fsid == here.f_fsid))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn near(&self, path: &Path, projects: &[PathBuf]) -> bool {
        is_near(path, projects)
    }

    fn check(&self, path: &Path, projects: &[PathBuf]) -> Result<(), SettingsError> {
        self.check_disk(path, projects, false)
    }

    #[cfg(not(target_os = "linux"))]
    fn check_disk(
        &self,
        path: &Path,
        projects: &[PathBuf],
        _through: bool,
    ) -> Result<(), SettingsError> {
        if self.near(path, projects) {
            Ok(())
        } else {
            Err(SettingsError::Network(path.to_owned()))
        }
    }
}

/// Checks the places of the settings that git reads for the work tree `top`: `git_dir` and
/// `common_dir` are the answers of `rev-parse --absolute-git-dir` and `--git-common-dir`. Commands may
/// write `top` and `writable`. `projects`: the project of the user and, when that is a copy, its
/// original. `top` may be a copy on another disk, and it is what git says, so it does not count as
/// one. What is refused:
/// - a git directory or settings file on a network drive, unless one of `projects` is there;
/// - a directory that commands may write, except a `.git` (of `top` only its own);
/// - a common directory that is not the one of a linked worktree (`<common>/worktrees/<name>`);
/// - a link in place of a file with settings, and one that commands may replace on the way there;
/// - a file with settings, or one that leads to them, with a second name (a hard link), and one
///   about whose names the system says nothing.
pub fn check(
    top: &Path,
    git_dir: &Path,
    common_dir: &Path,
    writable: &[PathBuf],
    projects: &[PathBuf],
) -> Result<Mounts, SettingsError> {
    check_with_mounts(top, git_dir, common_dir, writable, projects, Mounts::read())
}

fn check_with_mounts(
    top: &Path,
    git_dir: &Path,
    common_dir: &Path,
    writable: &[PathBuf],
    projects: &[PathBuf],
    mounts: Mounts,
) -> Result<Mounts, SettingsError> {
    let real = |path: &Path| path.canonicalize().map_err(|_| elsewhere(path));
    let root = real(top)?;
    #[cfg(target_os = "linux")]
    if mounts.table.covered_root() && git_dir == top.join(GIT) && git_dir.is_symlink() {
        outside::check_git_link(&root, git_dir)?;
    }
    let (top, git_dir, common_dir) = (root, real(git_dir)?, real(common_dir)?);
    let open = Open {
        top: top.clone(),
        writable: present(writable),
    };
    let projects = present(projects);
    for dir in [&common_dir, &git_dir] {
        mounts.check(dir, &projects)?;
        if !open.keeps(dir) {
            return Err(elsewhere(dir));
        }
    }
    let linked = common_dir.join("worktrees");
    if git_dir != common_dir && git_dir.parent() != Some(linked.as_path()) {
        return Err(elsewhere(&common_dir));
    }
    check_files(&top, &git_dir, &common_dir, &mounts, &projects)?;
    open.leads(&top.join(GIT), "gitdir: ", &git_dir)?;
    open.leads(&git_dir.join(COMMON), "", &common_dir)?;
    Ok(mounts)
}

/// [`check`] for a project with everything in the `.git` of its own directory `root`, where any
/// directory is open to commands.
pub fn check_own(root: &Path) -> Result<Mounts, SettingsError> {
    check_own_by(root, Path::canonicalize)
}

/// `real` gives the canonical path. Some RAM drives of Windows have none: there an ordinary `.git`
/// without a `commondir` is where its name says.
fn check_own_by(
    root: &Path,
    real: impl Fn(&Path) -> io::Result<PathBuf>,
) -> Result<Mounts, SettingsError> {
    let own = root.join(GIT);
    let has_no_path = real(root).is_err() && real(&own).is_err();
    if !has_no_path || own.is_symlink() || !own.is_dir() {
        return check(root, &own, &own, &[], &[root.to_owned()]);
    }
    let mounts = Mounts::read();
    let projects = [root.to_owned()];
    if cfg!(unix) {
        mounts.check(&own, &projects)?;
    }
    check_files(root, &own, &own, &mounts, &projects)?;
    let common = own.join(COMMON);
    if common.exists() {
        return Err(elsewhere(&common));
    }
    Ok(mounts)
}

/// Refuses a common directory in the directory for temporary files, when commands may write that
/// (`writable`) or could before (`earlier`), and no other of `writable`, nor one of `projects`, holds
/// the common one: the sandbox protects a `.git` in the directories that are open now.
pub fn check_temp(
    common_dir: &Path,
    writable: &[PathBuf],
    earlier: &[PathBuf],
    projects: &[PathBuf],
) -> Result<(), SettingsError> {
    let checked =
        shared_temp().map(|temp| check_temp_at(&temp, common_dir, writable, earlier, projects));
    checked.unwrap_or(Ok(()))
}

fn check_temp_at(
    temp: &Path,
    common_dir: &Path,
    writable: &[PathBuf],
    earlier: &[PathBuf],
    projects: &[PathBuf],
) -> Result<(), SettingsError> {
    let real = common_dir.canonicalize();
    let common_dir = real.map_err(|_| elsewhere(common_dir))?;
    let holds = |dir: &PathBuf| {
        dir.canonicalize()
            .is_ok_and(|dir| common_dir.starts_with(dir))
    };
    let is_temp = |dir: &PathBuf| dir.canonicalize().is_ok_and(|dir| dir == temp);
    let is_open = common_dir.starts_with(temp) && writable.iter().chain(earlier).any(is_temp);
    let others = writable.iter().filter(|dir| !is_temp(dir));
    if is_open && !others.chain(projects).any(holds) {
        return Err(SettingsError::Temporary(common_dir));
    }
    Ok(())
}

/// The directory for temporary files, canonical, where commands of the Linux sandbox see that of the
/// user and not one of the session.
fn shared_temp() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let temp = std::env::temp_dir().canonicalize().ok()?;
    let is_replaced = PRIVATE_DIRS.iter().any(|(_, dir)| temp == Path::new(dir));
    (!is_replaced).then_some(temp)
}

/// The files that hold the settings or lead to them have to be ordinary ones with one name: what a
/// link leads to, or a file by its other name, may be changed there.
fn check_files(
    top: &Path,
    git_dir: &Path,
    common_dir: &Path,
    mounts: &Mounts,
    projects: &[PathBuf],
) -> Result<(), SettingsError> {
    let settings = [
        common_dir.join("config"),
        git_dir.join("config.worktree"),
        git_dir.join(COMMON),
    ];
    if let Some(link) = settings.iter().find(|file| file.is_symlink()) {
        return Err(SettingsError::Linked(link.clone()));
    }
    for file in settings {
        let count = names(&file);
        // A file on Unix may itself be a mount point.
        if cfg!(unix) && count.is_ok() {
            mounts.check(&file, projects)?;
        }
        one_name(file, count)?;
    }
    let pointer = top.join(GIT);
    if pointer.is_file() {
        check_names(pointer)?;
    }
    Ok(())
}

/// Refuses the file `path` when it has another name (a hard link), and when that is not known.
pub(crate) fn check_names(path: PathBuf) -> Result<(), SettingsError> {
    let count = names(&path);
    one_name(path, count)
}

/// Refuses the file `path` when it has more names than this one (hard links), and when the system
/// gives an error in place of their `count`. A file that is not there is accepted.
fn one_name(path: PathBuf, count: io::Result<u64>) -> Result<(), SettingsError> {
    match count {
        Ok(count) if count <= 1 => Ok(()),
        Ok(_) => Err(SettingsError::Shared(path)),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(())
        }
        Err(error) => Err(SettingsError::Unread {
            file: path,
            error: error.to_string(),
        }),
    }
}

#[cfg(unix)]
fn names(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt as _;
    path.symlink_metadata().map(|file| file.nlink())
}

#[cfg(windows)]
fn names(path: &Path) -> io::Result<u64> {
    naparnik_winsandbox::names(path).map(u64::from)
}

fn elsewhere(path: &Path) -> SettingsError {
    SettingsError::Elsewhere(path.to_owned())
}

/// Those of `dirs` that are there, canonical: nothing lies in the others.
fn present(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let dirs = dirs.iter().map(|dir| dir.canonicalize());
    dirs.filter_map(Result::ok).collect()
}

/// Whether `path` is on a disk of this computer or on the network drive of one of `projects`. All are
/// canonical: whatever the spelling, a network drive then begins with its server and its share.
fn is_near(path: &Path, projects: &[PathBuf]) -> bool {
    let mut own = projects.iter().filter_map(|project| share(project));
    share(path).is_none_or(|it| own.any(|own| own.eq_ignore_ascii_case(it)))
}

/// What a canonical `path` begins with when that is no disk of this computer (Windows).
fn share(path: &Path) -> Option<&OsStr> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => None,
            _ => Some(prefix.as_os_str()),
        },
        _ => None,
    }
}

/// What commands may write, canonical.
struct Open {
    top: PathBuf,
    writable: Vec<PathBuf>,
}

impl Open {
    /// Whether commands cannot change the settings in `dir`: it is outside, or a `.git`.
    fn keeps(&self, dir: &Path) -> bool {
        if let Ok(rest) = dir.strip_prefix(&self.top) {
            return rest.starts_with(GIT) && is_git(rest);
        }
        let below = |open: &PathBuf| dir.strip_prefix(open).ok();
        self.writable.iter().filter_map(below).all(is_git)
    }

    fn holds(&self, dir: &Path) -> bool {
        dir.starts_with(&self.top) || self.writable.iter().any(|open| dir.starts_with(open))
    }

    /// Checks the way that `pointer` shows to the directory `target`: a link, or a file with the path
    /// after `mark`. None is there when `pointer` is a directory or missing.
    fn leads(&self, pointer: &Path, mark: &str, target: &Path) -> Result<(), SettingsError> {
        let named = if pointer.is_symlink() {
            fs::read_link(pointer).ok()
        } else if pointer.is_dir() {
            return Ok(());
        } else {
            match fs::read_to_string(pointer) {
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                text => text.ok().and_then(|text| {
                    let path = text.strip_prefix(mark)?.trim_end_matches(['\n', '\r']);
                    Some(PathBuf::from(path))
                }),
            }
        };
        let base = pointer.parent().unwrap_or(pointer);
        let way = named.map(|path| base.join(path));
        let is_fixed = |way: &PathBuf| {
            way.canonicalize().is_ok_and(|real| real == target)
                && !way.ancestors().any(|step| self.may_replace(step))
        };
        if way.as_ref().is_some_and(is_fixed) {
            return Ok(());
        }
        Err(elsewhere(way.as_deref().unwrap_or(pointer)))
    }

    /// Whether `step` is a link that commands may replace by another.
    fn may_replace(&self, step: &Path) -> bool {
        let dir = step.parent().and_then(|dir| dir.canonicalize().ok());
        step.is_symlink() && dir.is_none_or(|dir| self.holds(&dir))
    }
}

/// Whether `rest`, a path below a directory that commands may write, is a `.git` or one of [`INNER`]
/// in it.
fn is_git(rest: &Path) -> bool {
    let names = rest.components().map(Component::as_os_str);
    let mut names = names.skip_while(|name| *name != GIT);
    let inner = |name: &OsStr| INNER.iter().any(|it| name == *it);
    names.next().is_some() && names.next().is_none_or(inner)
}

#[cfg(test)]
mod tests;
