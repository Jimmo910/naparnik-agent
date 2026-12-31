//! Serialize the final comparison and rename across editing sessions.

use std::fmt::Write as _;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read as _};
use std::path::Path;

use tempfile::NamedTempFile;

use super::{Existing, ReadRecord};

pub(super) struct EditLock(File);

impl Drop for EditLock {
    fn drop(&mut self) {
        // Closing alone can leave a child started by another thread holding
        // the lock between fork and exec.
        let _ = self.0.unlock();
    }
}

/// Keep a stable name across renames.
pub(super) fn lock(data: &Path, target: &Path) -> Result<EditLock, TryLockError> {
    let file = open_lock(data, target).map_err(TryLockError::Error)?;
    file.try_lock()?;
    Ok(EditLock(file))
}

fn open_lock(data: &Path, target: &Path) -> io::Result<File> {
    if data.as_os_str().is_empty() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let dir = data.join("edit-locks");
    fs::create_dir_all(&dir)?;
    let mut key = String::new();
    for byte in ReadRecord::digest(target.as_os_str().as_encoded_bytes()) {
        let _ = write!(key, "{byte:02x}");
    }
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(key + ".lock"))
}

pub(super) fn persist(
    tmp: NamedTempFile,
    old: &Existing,
    lock: Result<EditLock, TryLockError>,
) -> io::Result<bool> {
    // A busy lock means another writer. If locking is unavailable, the full
    // comparison still applies, even on file systems without advisory locks.
    let _guard = match lock {
        Ok(file) => Some(file),
        Err(TryLockError::WouldBlock) => return Ok(false),
        Err(TryLockError::Error(_)) => None,
    };
    tmp.as_file().set_permissions(old.meta.permissions())?;
    if !current(old)? {
        return Ok(false);
    }
    tmp.persist(&old.canonical).map_err(|e| e.error)?;
    Ok(true)
}

fn current(old: &Existing) -> io::Result<bool> {
    let path = &old.canonical;
    let (Ok(now), Ok(time)) = (fs::symlink_metadata(path), old.meta.modified()) else {
        return Ok(false);
    };
    if !now.is_file() || now.len() != old.meta.len() || now.modified().ok() != Some(time) {
        return Ok(false);
    }
    let file = &File::open(path)?;
    if !same_file(file, path)? {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.take(now.len().saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(ReadRecord::digest(&bytes) == old.record.sha256)
}

#[cfg(unix)]
fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let opened = file.metadata()?;
    let named = path.symlink_metadata()?;
    Ok(opened.dev() == named.dev() && opened.ino() == named.ino())
}

#[cfg(windows)]
fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    naparnik_winsandbox::same_file(file, &File::open(path)?)
}

#[cfg(all(test, unix))]
#[test]
fn an_inherited_descriptor_does_not_delay_the_next_edit() {
    let data = tempfile::tempdir().unwrap();
    let target = data.path().join("f.txt");
    let acquire = || lock(data.path(), &target);
    let held = acquire().unwrap();
    // Keep the same open file description alive as a child between fork and exec.
    let inherited = held.0.try_clone().unwrap();
    assert!(matches!(acquire(), Err(TryLockError::WouldBlock)));
    drop(held);
    let next = acquire().unwrap();
    drop(inherited);
    assert!(matches!(acquire(), Err(TryLockError::WouldBlock)));
    drop(next);
}
