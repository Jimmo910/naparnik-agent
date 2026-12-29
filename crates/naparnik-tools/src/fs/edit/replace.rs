//! Serialize the final comparison and rename across editing sessions.

use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::Path;

use tempfile::NamedTempFile;

use super::{Existing, ReadRecord};

pub(super) fn persist(tmp: NamedTempFile, old: &Existing) -> io::Result<bool> {
    let target = &old.canonical;
    tmp.as_file().set_permissions(old.meta.permissions())?;
    let Some(guard) = lock(target)? else {
        return Ok(false);
    };
    if !current(&guard, old)? {
        return Ok(false);
    }
    tmp.persist(target).map_err(|e| e.error)?;
    drop(guard);
    Ok(true)
}

#[cfg(unix)]
pub(super) fn lock(target: &Path) -> io::Result<Option<File>> {
    use std::fs::TryLockError;
    let file = match File::open(target) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Windows needs the destination closed for replacement. Reserve a sibling
/// under the canonical name, removed by the system when the handle closes.
#[cfg(windows)]
pub(super) fn lock(target: &Path) -> io::Result<Option<File>> {
    use std::fmt::Write as _;
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const ERROR_SHARING_VIOLATION: i32 = 32;

    let name = target.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let mut key = String::from(".naparnik-");
    for byte in ReadRecord::digest(name.as_encoded_bytes()) {
        let _ = write!(key, "{byte:02x}");
    }
    let path = target.with_file_name(key + ".lock");
    let result = File::options()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(&path);
    match result {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied && path.exists() => Ok(None),
        Err(e) => Err(e),
    }
}

fn current(_guard: &File, old: &Existing) -> io::Result<bool> {
    let path = &old.canonical;
    let (Ok(now), Ok(time)) = (fs::symlink_metadata(path), old.meta.modified()) else {
        return Ok(false);
    };
    if !now.is_file() || now.len() != old.meta.len() || now.modified().ok() != Some(time) {
        return Ok(false);
    }
    #[cfg(unix)]
    let file = _guard;
    #[cfg(windows)]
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
