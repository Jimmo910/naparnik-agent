//! Short per-user paths independent of a child command's environment.

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, CWD, Mode, chmodat};
use rustix::process::geteuid;

pub(super) fn directory() -> PathBuf {
    let uid = geteuid().as_raw();
    PathBuf::from(format!("/private/var/tmp/naparnik-{uid}"))
}

fn private(dir: &Path) -> io::Result<()> {
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != geteuid().as_raw() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    if meta.mode() & 0o777 != 0o700 {
        chmodat(
            CWD,
            dir,
            Mode::from_raw_mode(0o700),
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        let checked = dir.symlink_metadata()?;
        if (meta.dev(), meta.ino()) != (checked.dev(), checked.ino())
            || checked.mode() & 0o777 != 0o700
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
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

pub(super) fn prepare(dir: &Path) -> io::Result<()> {
    if let Err(error) = fs::DirBuilder::new().mode(0o700).create(dir)
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    private(dir)
}

pub(super) fn mark(pid: u32) -> io::Result<Marker> {
    let dir = directory();
    prepare(&dir)?;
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
    active_in(&directory(), pid, |dir| dir.read_dir())
}

fn active_in(dir: &Path, pid: u32, list: impl FnOnce(&Path) -> io::Result<fs::ReadDir>) -> bool {
    if private(dir).is_err() {
        return false;
    }
    let entries = match list(dir) {
        Ok(entries) => entries,
        Err(error) => return error.kind() == io::ErrorKind::PermissionDenied,
    };
    let Ok(probe) = UnixDatagram::unbound() else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn the_directory_is_private_for_both_creation_and_lookup() {
        let root = tempfile::tempdir_in("/private/var/tmp").unwrap();
        let dir = root.path().join("markers");
        prepare(&dir).unwrap();
        let _socket = UnixDatagram::bind(dir.join("23-live")).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(active_in(&dir, 23, |p| p.read_dir()));
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
        assert!(active_in(&dir, 23, |_| Err(
            io::ErrorKind::PermissionDenied.into()
        )));
        assert!(!active_in(
            &dir,
            23,
            |_| Err(io::ErrorKind::NotFound.into())
        ));
        let link = root.path().join("link");
        symlink(&dir, &link).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(prepare(&link).is_err());
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o755);
    }
}
