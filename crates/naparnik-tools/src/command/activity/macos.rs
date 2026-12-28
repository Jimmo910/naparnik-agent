//! Short per-user paths independent of a child command's environment.

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

use rustix::process::geteuid;

pub(super) fn directory() -> PathBuf {
    let uid = geteuid().as_raw();
    PathBuf::from(format!("/private/var/tmp/naparnik-{uid}"))
}

fn private(dir: &Path) -> io::Result<()> {
    let meta = dir.symlink_metadata()?;
    if meta.is_dir() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o777 == 0o700 {
        Ok(())
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

pub(super) struct Marker {
    _socket: UnixDatagram,
    pub(super) path: PathBuf,
    identity: (u64, u64),
}

fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let meta = path.symlink_metadata()?;
    if !meta.file_type().is_socket() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((meta.dev(), meta.ino()))
}

impl Marker {
    pub(super) fn intact(&self) -> bool {
        identity(&self.path).is_ok_and(|key| key == self.identity)
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        if self.intact() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) fn mark(pid: u32) -> io::Result<Marker> {
    let dir = directory();
    if let Err(error) = fs::DirBuilder::new().mode(0o700).create(&dir)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    private(&dir)?;
    let suffix = RandomState::new().hash_one(pid);
    let path = dir.join(format!("{pid}-{suffix:016x}"));
    let socket = UnixDatagram::bind(&path)?;
    Ok(Marker {
        _socket: socket,
        identity: identity(&path)?,
        path,
    })
}

pub(super) fn active(pid: u32) -> bool {
    let dir = directory();
    if private(&dir).is_err() {
        return false;
    }
    let (Ok(entries), Ok(probe)) = (dir.read_dir(), UnixDatagram::unbound()) else {
        return false;
    };
    let prefix = format!("{pid}-");
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(prefix.as_bytes())
            && entry.file_type().is_ok_and(|kind| kind.is_socket())
            && probe.connect(entry.path()).is_ok()
    })
}
