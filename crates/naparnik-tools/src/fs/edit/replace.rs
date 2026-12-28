//! Serialize the final comparison and rename across editing sessions.

use std::fs::{self, File, TryLockError};
use std::io::{self, Read as _};
use std::path::Path;

use tempfile::NamedTempFile;

use super::{Existing, ReadRecord};

pub(super) fn persist(tmp: NamedTempFile, old: &Existing) -> io::Result<bool> {
    let target = &old.canonical;
    tmp.as_file().set_permissions(old.meta.permissions())?;
    let file = match File::open(target) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(false),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    // Another session may have replaced the file between open and lock.
    if !current(&file, old)? {
        return Ok(false);
    }
    tmp.persist(target).map_err(|e| e.error)?;
    drop(file);
    Ok(true)
}

fn current(file: &File, old: &Existing) -> io::Result<bool> {
    let path = &old.canonical;
    let (Ok(now), Ok(time)) = (fs::symlink_metadata(path), old.meta.modified()) else {
        return Ok(false);
    };
    if !now.is_file() || now.len() != old.meta.len() || now.modified().ok() != Some(time) {
        return Ok(false);
    }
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
