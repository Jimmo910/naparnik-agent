//! One live marker per launched command. Identify the launcher by its PID in the
//! process tree, independently of the command line, executable path and environment.

use std::io;

/// Start before spawn and hold through the wait, including background work.
/// Each command also receives the environment marker at spawn.
#[must_use]
pub struct Activity {
    marker: io::Result<platform::Marker>,
}

impl Activity {
    pub fn start() -> Self {
        Self {
            marker: platform::mark(std::process::id()),
        }
    }

    pub fn error(&self) -> Option<&io::Error> {
        self.marker.as_ref().err()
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
                Err(e) if occupied(&e) => continue,
                result => return result.map(|socket| Marker { _socket: socket }),
            }
        }
        Err(io::ErrorKind::AddrInUse.into())
    }

    fn occupied(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
        )
    }

    pub(super) fn active(pid: u32) -> bool {
        let Ok(probe) = UnixDatagram::unbound() else {
            return false;
        };
        (0..SLOTS).any(|slot| address(pid, slot).is_ok_and(|a| probe.connect_addr(&a).is_ok()))
    }
}

#[cfg(windows)]
mod platform {
    pub(super) use naparnik_winsandbox::ancestry::{active, mark};
    pub(super) type Marker = std::os::windows::io::OwnedHandle;
}
