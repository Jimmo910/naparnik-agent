//! The session lock: an OS advisory lock on `<id>.lock` next to the journal, so that two
//! processes (or two handles in one process) never run the same session.
//!
//! The lock is [`File::try_lock`] (`flock` on Unix, `LockFileEx` on Windows) on the lock file,
//! held for as long as the [`SessionLock`] keeps the file open. The OS drops it when the file is
//! closed or the holder dies in any way (SIGKILL, SIGHUP, a closed console), so there is no
//! staleness rule and no probing of the holder. The file holds the holder's pid and start time
//! only for the message of a refused open; it is never used to decide anything.
//!
//! Releasing the lock never removes the file: a process that opened the old file before the
//! removal and one that created a new file after it could both lock "the" lock. The file goes
//! with its journal ([`super::remove_journal_files`]), which the retention job calls while it
//! holds the lock itself.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::time::format_rfc3339;
use crate::text;

/// Extension of lock files (`<id>.lock`).
pub const LOCK_EXT: &str = "lock";

/// What a lock file says about its holder (for messages only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockInfo {
    pub pid: u32,
    /// RFC 3339, UTC.
    pub started_at: String,
}

/// The session cannot be locked.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// Another handle holds the lock. `info` is what its file says (`None`: unreadable, e.g.
    /// on Windows, where the locked file cannot be read by others).
    #[error("{} {}", text::SESSION_LOCKED, holder(.info.as_ref()))]
    Held {
        path: PathBuf,
        info: Option<LockInfo>,
    },
    #[error("{} {}: {source}", text::SESSION_LOCK_FAILED, .path.display())]
    Io { path: PathBuf, source: io::Error },
}

fn holder(info: Option<&LockInfo>) -> String {
    match info {
        Some(info) => format!(
            "({} {}, {} {})",
            text::SESSION_LOCK_PID,
            info.pid,
            text::SESSION_LOCK_SINCE,
            info.started_at
        ),
        None => text::SESSION_LOCK_UNKNOWN.to_owned(),
    }
}

/// The lock file of `journal`: the same name with the extension [`LOCK_EXT`].
pub fn lock_path(journal: &Path) -> PathBuf {
    journal.with_extension(LOCK_EXT)
}

/// A held session lock; dropping it releases the lock and closes the file.
#[derive(Debug)]
pub struct SessionLock {
    path: PathBuf,
    /// Open for the life of the lock: the OS lock belongs to this handle.
    file: File,
}

impl Drop for SessionLock {
    /// Not left to the closing: a program that another thread is starting right now has a copy of
    /// the handle until its `exec`, and the session would look open for that moment.
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl SessionLock {
    /// Locks the session of `journal` for this handle; [`LockError::Held`] when any other
    /// handle (of this or another process) holds it.
    pub fn acquire(journal: &Path) -> Result<Self, LockError> {
        let path = lock_path(journal);
        let io_error = |source| LockError::Io {
            path: path.clone(),
            source,
        };
        let mut file = open_lock_file(&path).map_err(io_error)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let info = read_info(&path);
                return Err(LockError::Held { path, info });
            }
            Err(TryLockError::Error(e)) => return Err(io_error(e)),
        }
        // The holder's data is only for messages: a failed write leaves the lock valid.
        let _ = write_info(&mut file);
        Ok(Self { path, file })
    }

    /// The lock file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn read_info(path: &Path) -> Option<LockInfo> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<LockInfo>(&bytes).ok())
}

fn write_info(file: &mut File) -> io::Result<()> {
    let info = LockInfo {
        pid: std::process::id(),
        started_at: format_rfc3339(SystemTime::now()),
    };
    let bytes = serde_json::to_vec(&info).map_err(io::Error::other)?;
    file.set_len(0)?;
    file.rewind()?;
    file.write_all(&bytes)?;
    file.flush()
}

/// Opens (creating if needed, never truncating before the lock is ours) the lock file.
fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
