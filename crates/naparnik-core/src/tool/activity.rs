//! One live marker per launched command. Identify the launcher by its PID in the
//! process tree, independently of the command line, executable path and environment.

use std::io;

/// Start before spawn and hold through the wait, including background work.
/// Concurrent commands own independent markers. A launcher needs a marker
/// before it can start work on behalf of the model.
#[must_use]
pub struct Activity {
    _marker: platform::Marker,
}

impl Activity {
    pub fn start() -> io::Result<Self> {
        Ok(Self {
            _marker: platform::mark(std::process::id())?,
        })
    }

    /// Only call for a PID supplied by the OS while walking our own ancestors.
    pub fn active(pid: u32) -> bool {
        platform::active(pid)
    }
}

#[cfg(unix)]
mod platform {
    #[cfg(target_os = "linux")]
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    use super::io;

    pub(super) struct Marker {
        _socket: UnixDatagram,
    }

    // Probe only live sockets. No messages or file descriptors are exchanged.
    const SLOTS: u32 = 128;

    #[cfg(target_os = "linux")]
    fn address(pid: u32, slot: u32) -> io::Result<SocketAddr> {
        SocketAddr::from_abstract_name(format!("naparnik.command.v1.{pid}.{slot}"))
    }

    #[cfg(not(target_os = "linux"))]
    fn address(pid: u32, slot: u32) -> io::Result<SocketAddr> {
        SocketAddr::from_pathname(format!("/tmp/naparnik.command.v1.{pid}.{slot}"))
    }

    #[cfg(not(target_os = "linux"))]
    impl Drop for Marker {
        fn drop(&mut self) {
            if let Ok(addr) = self._socket.local_addr()
                && let Some(path) = addr.as_pathname()
            {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    pub(super) fn mark(pid: u32) -> io::Result<Marker> {
        for slot in 0..SLOTS {
            match UnixDatagram::bind_addr(&address(pid, slot)?) {
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => continue,
                result => return result.map(|socket| Marker { _socket: socket }),
            }
        }
        Err(io::ErrorKind::AddrInUse.into())
    }

    pub(super) fn active(pid: u32) -> bool {
        let Ok(probe) = UnixDatagram::unbound() else {
            return false;
        };
        (0..SLOTS).any(|slot| address(pid, slot).is_ok_and(|a| probe.connect_addr(&a).is_ok()))
    }
}

#[cfg(not(unix))]
mod platform {
    use std::fs::{self, File, TryLockError};
    use std::path::PathBuf;

    use super::io;

    pub(super) struct Marker {
        file: Option<tempfile::NamedTempFile>,
        dir: PathBuf,
    }

    fn directory(pid: u32) -> io::Result<PathBuf> {
        let base = directories::BaseDirs::new()
            .ok_or(io::ErrorKind::NotFound)?
            .data_local_dir()
            .to_owned();
        Ok(base.join(format!("naparnik.command.v1.{pid}")))
    }

    pub(super) fn mark(pid: u32) -> io::Result<Marker> {
        let dir = directory(pid)?;
        match fs::create_dir(&dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !dir.symlink_metadata()?.is_dir() {
                    return Err(e);
                }
            }
            other => other?,
        }
        let make = || tempfile::Builder::new().prefix("active-").tempfile_in(&dir);
        // The last concurrent command may have removed the empty directory.
        let file = match make() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(&dir)?;
                make()?
            }
            other => other?,
        };
        file.as_file().try_lock()?;
        Ok(Marker {
            file: Some(file),
            dir,
        })
    }

    impl Drop for Marker {
        fn drop(&mut self) {
            drop(self.file.take());
            let _ = fs::remove_dir(&self.dir);
        }
    }

    pub(super) fn active(pid: u32) -> bool {
        let Ok(dir) = directory(pid) else {
            return false;
        };
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return false;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        entries.take(256).flatten().any(|entry| {
            entry.file_name().to_string_lossy().starts_with("active-")
                && entry.file_type().is_ok_and(|t| t.is_file())
                && File::open(entry.path()).is_ok_and(|file| {
                    matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
                })
        })
    }
}
