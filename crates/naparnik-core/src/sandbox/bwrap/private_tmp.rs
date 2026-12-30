//! The sandbox's own `/tmp` and `/var/tmp`. The host's `/tmp` holds the sockets of the
//! user's terminal multiplexers and editors (`/tmp/tmux-<uid>/default`: `tmux -S <it> run-shell
//! <cmd>` runs a command in the user's tmux server, outside the sandbox); a Unix socket is
//! reached through the file system, so the network namespace does not stop that.
//!
//! So every command of a session sees one directory of the session at `/tmp` and another at
//! `/var/tmp`, instead of the host's: [`PrivateTmp`] makes `<data dir>/sandbox-tmp/
//! naparnik-sandbox-<pid>-XXXXXX` (mode 0700, `tmp` and `var-tmp` in it, both 0700, the modes set
//! explicitly whatever the umask) at the first command and removes that exact
//! directory at the end of the session ([`PrivateTmp::remove`], and when it is dropped). Files a
//! command leaves there stay visible to the next commands of the session, not to the user's
//! other programs.
//!
//! The directory lives in the program's data directory, never in the system temp
//! directory. That one is a write root when `TMPDIR` is set (`/tmp/user/<uid>`, `~/tmp`), and a
//! command could replace the session's `tmp` there with a symlink to the home directory, which
//! the next command would get bound read-write at `/tmp` (bwrap follows a symlink in a bind's
//! source). The data directory is hidden from commands ([`SandboxPolicy::read_deny`]); bwrap
//! takes a bind's source from the host's tree, so hiding it does not stop the bind. Before every
//! command the session's directory, `tmp` and `var-tmp` are checked with `lstat` to be the
//! directories the session made (same device and inode, owned by the same user, not symlinks);
//! otherwise the command is refused ([`TmpProblem::Replaced`]). A data directory on a
//! read-only or `noexec` file system refuses the commands too ([`mountinfo`]): no silent fallback
//! to the host's `/tmp`. When a session makes its directory it removes the directories of our own
//! name pattern in `<data dir>/sandbox-tmp` that are older than a day and whose process is gone
//! (sessions that were killed); nothing else is touched.
//!
//! [`apply`] puts the two binds into the mounts: a write root that IS `/tmp` or `/var/tmp` (the
//! system temp directory without `TMPDIR`) is replaced by them; write roots below them (a project
//! in `/tmp/x`) are bound from the host on top. Only restrictions for those roots and their
//! parents apply inside a private mount.
//! A `TMPDIR` elsewhere stays a write root of the host's.
//!
//! [`SandboxPolicy::read_deny`]: crate::sandbox::SandboxPolicy::read_deny

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use super::BwrapMounts;
use super::mountinfo::{self, MountProblem};
use crate::sandbox::SandboxError;

/// The private directories: the name inside the session's directory and where it is mounted.
pub const PRIVATE_DIRS: [(&str, &str); 2] = [("tmp", "/tmp"), ("var-tmp", "/var/tmp")];

/// The directory in the program's data directory that holds the sessions' directories.
pub const BASE_NAME: &str = "sandbox-tmp";

/// The name prefix of the session's directory (followed by the process id and a random part).
pub const PREFIX: &str = "naparnik-sandbox-";

/// A session directory of a gone process older than this is removed at the next session start.
pub const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Why the session's private `/tmp` cannot be used (the command is refused).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmpProblem {
    /// The policy names no data directory (a default policy).
    NoDataDir,
    /// The data directory's file system is mounted read-only.
    ReadOnly,
    /// The data directory's file system is mounted `noexec`.
    NoExec,
    /// The directory or one in it is not (any more) the real directory the session made: a
    /// symlink, a file, another directory.
    Replaced,
    /// The private mount and this read-only bind require the same part of the tree.
    Overlap(PathBuf),
    /// Making it failed (the OS error).
    Io(String),
}

/// Device, inode and owner of a directory (`lstat`): what the session made.
type Identity = (u64, u64, u32);

/// The identity of `path` when it is a real directory (not a symlink).
fn identity(path: &Path) -> Option<Identity> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino(), meta.uid()))
    }
    #[cfg(not(unix))]
    {
        Some((0, 0, 0))
    }
}

/// Sets mode 0700 on `path` (Unix; the umask does not narrow an explicit `chmod`).
fn make_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// The directory of one session.
#[derive(Debug)]
struct Session {
    dir: tempfile::TempDir,
    /// Canonical.
    path: PathBuf,
    /// The session's directory, its `tmp` and its `var-tmp`, as made.
    made: Vec<(PathBuf, Identity)>,
}

impl Session {
    /// Makes the session's directory in `base` (which is made too, when missing; its parent must
    /// exist).
    fn make(base: &Path) -> Result<Self, SandboxError> {
        let refuse = |problem| SandboxError::PrivateTmp {
            dir: base.to_path_buf(),
            problem,
        };
        let io = |e: io::Error| refuse(TmpProblem::Io(e.to_string()));
        let parent = base.parent().unwrap_or(base);
        let parent = fs::canonicalize(parent).map_err(io)?;
        match mountinfo::problem(&parent) {
            Some(MountProblem::ReadOnly) => return Err(refuse(TmpProblem::ReadOnly)),
            Some(MountProblem::NoExec) => return Err(refuse(TmpProblem::NoExec)),
            None => {}
        }
        match fs::symlink_metadata(base) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(refuse(TmpProblem::Replaced)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(base).map_err(io)?;
                make_private(base).map_err(io)?;
            }
            Err(e) => return Err(io(e)),
        }
        let prefix = format!("{PREFIX}{}-", std::process::id());
        let mut builder = tempfile::Builder::new();
        builder.prefix(&prefix);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = builder.tempdir_in(base).map_err(io)?;
        make_private(dir.path()).map_err(io)?;
        for (name, _) in PRIVATE_DIRS {
            let sub = dir.path().join(name);
            fs::create_dir(&sub).map_err(io)?;
            make_private(&sub).map_err(io)?;
        }
        let path = fs::canonicalize(dir.path()).map_err(io)?;
        let mut made = Vec::new();
        for sub in [path.clone(), path.join("tmp"), path.join("var-tmp")] {
            let id = identity(&sub).ok_or_else(|| refuse(TmpProblem::Replaced))?;
            made.push((sub, id));
        }
        Ok(Self { dir, path, made })
    }

    /// The directories are still the ones made, owned by the user who made them.
    fn intact(&self) -> bool {
        self.made
            .iter()
            .all(|(path, id)| identity(path).as_ref() == Some(id))
    }
}

/// The session's directory for the private `/tmp` and `/var/tmp`, made at first use.
#[derive(Debug, Default)]
pub struct PrivateTmp {
    /// Where the directories are made instead of `<data dir>/sandbox-tmp` (tests).
    base: Option<PathBuf>,
    dir: Mutex<Option<Session>>,
}

impl PrivateTmp {
    /// Directories made in `<data dir>/`[`BASE_NAME`] of the policy.
    pub fn new() -> Self {
        Self::default()
    }

    /// Directories made in `base` (tests).
    pub fn in_base(base: PathBuf) -> Self {
        Self {
            base: Some(base),
            dir: Mutex::default(),
        }
    }

    /// The session's directory (canonical), made now in `data_dir` (the policy's
    /// [`crate::sandbox::SandboxPolicy::data_dir`]) if it was not yet; `Err` when it cannot be
    /// made or is no longer the directory the session made.
    pub fn dir(&self, data_dir: &Path) -> Result<PathBuf, SandboxError> {
        let mut dir = self.dir.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = dir.as_ref() {
            if !session.intact() {
                return Err(SandboxError::PrivateTmp {
                    dir: session.path.clone(),
                    problem: TmpProblem::Replaced,
                });
            }
            return Ok(session.path.clone());
        }
        let base = match &self.base {
            Some(base) => base.clone(),
            None if data_dir.as_os_str().is_empty() => {
                return Err(SandboxError::PrivateTmp {
                    dir: PathBuf::new(),
                    problem: TmpProblem::NoDataDir,
                });
            }
            None => data_dir.join(BASE_NAME),
        };
        let session = Session::make(&base)?;
        remove_stale(&base, &session);
        let path = session.path.clone();
        *dir = Some(session);
        Ok(path)
    }

    /// The session's directory if it was made (tests).
    pub fn path(&self) -> Option<PathBuf> {
        let dir = self.dir.lock().unwrap_or_else(PoisonError::into_inner);
        dir.as_ref().map(|session| session.path.clone())
    }

    /// Removes the session's directory with everything in it (the session ends); the next command
    /// would make a new one. A directory that is no longer the one made is left alone.
    pub fn remove(&self) {
        let taken = self
            .dir
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(session) = taken {
            if session.intact() {
                // Best effort: a directory a command made unreadable stays (in the data directory).
                let _ = session.dir.close();
            } else {
                let _ = session.dir.keep();
            }
        }
    }
}

/// Removes the directories of killed sessions in `base`: real directories (not symlinks) named
/// [`PREFIX`]`<pid>-...`, owned by the user of `ours`, older than [`STALE_AFTER`] (compared with
/// the time `ours` was made: no clock is read) and whose process is gone (`/proc/<pid>`; without
/// `/proc` nothing is removed).
fn remove_stale(base: &Path, ours: &Session) {
    let Some((_, (_, _, uid))) = ours.made.first() else {
        return;
    };
    let Ok(now) = fs::symlink_metadata(&ours.path).and_then(|m| m.modified()) else {
        return;
    };
    if !Path::new("/proc/self").is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(PREFIX) else {
            continue;
        };
        let path = entry.path();
        let owned = identity(&path).is_some_and(|(_, _, owner)| owner == *uid);
        let old = fs::symlink_metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|made| now.duration_since(made).ok())
            .is_some_and(|age| age > STALE_AFTER);
        let pid = rest.split('-').next().unwrap_or_default();
        let alive = !pid.is_empty() && Path::new("/proc").join(pid).exists();
        if owned && old && !alive && path.file_name() != ours.path.file_name() {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Where a command sees the session's `tmp`; `None`: [`apply`] leaves it out on this host.
pub fn seen_at() -> Option<PathBuf> {
    let [(_, dest), _] = PRIVATE_DIRS;
    let dest = Path::new(dest);
    identity(dest).map(|_| dest.to_path_buf())
}

/// Host data below a private mount belongs to an explicit write root below it.
/// Keep each private mount in place when applying the final read-only binds.
pub(super) fn check_read_only(mounts: &BwrapMounts, path: &Path) -> Result<(), SandboxError> {
    for (_, dest) in &mounts.private_tmp {
        let explicit =
            |root: &PathBuf| root != dest && root.starts_with(dest) && path.starts_with(root);
        if dest.starts_with(path)
            || (path.starts_with(dest) && !mounts.write_roots.iter().any(explicit))
        {
            return Err(SandboxError::PrivateTmp {
                dir: dest.clone(),
                problem: TmpProblem::Overlap(path.to_path_buf()),
            });
        }
    }
    Ok(())
}

/// `mounts` with the private `/tmp` and `/var/tmp` of the session's directory `session` (each
/// only where the host has a real directory, not a symlink): see the module documentation.
pub fn apply(mounts: &mut BwrapMounts, session: &Path) {
    for (name, dest) in PRIVATE_DIRS {
        let dest = Path::new(dest);
        if !fs::symlink_metadata(dest).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        mounts.write_roots.retain(|root| root != dest);
        let roots = &mounts.write_roots;
        let outer = roots.iter().any(|root| dest.starts_with(root));
        let held = |path: &PathBuf| {
            if !path.starts_with(dest) {
                return true;
            }
            // Keep restrictions on a nested host root and on the way to it.
            roots
                .iter()
                .any(|root| root.starts_with(dest) && path.starts_with(root))
                || (outer && (path == dest || roots.iter().any(|root| root.starts_with(path))))
        };
        mounts.read_only.retain(held);
        mounts.hidden_files.retain(held);
        mounts.hidden_dirs.retain(held);
        mounts
            .private_tmp
            .push((session.join(name), dest.to_path_buf()));
    }
}
