//! One live marker per launched command. Identify the launcher by its PID in the
//! process tree, independently of the command line, executable path and environment.

use std::io;

use naparnik_core::protocol::Event;
use naparnik_core::tool::ToolContext;

/// Start before spawn and hold through the wait, including background work.
/// Each command also receives the environment marker at spawn.
#[must_use]
pub struct Activity {
    marker: io::Result<platform::Marker>,
    #[cfg(target_os = "macos")]
    report: Option<Box<dyn Fn() + Send + Sync>>,
}

impl Activity {
    pub fn start() -> Self {
        Self {
            marker: platform::mark(std::process::id()),
            #[cfg(target_os = "macos")]
            report: None,
        }
    }

    pub(super) fn command(ctx: &ToolContext) -> Self {
        Self::for_command(platform::mark(std::process::id()), ctx)
    }

    /// Keep the host's notification with the marker through the wait.
    pub fn with_report(report: impl Fn() + Send + Sync + 'static) -> Self {
        Self::watch(platform::mark(std::process::id()), report)
    }

    fn for_command(marker: io::Result<platform::Marker>, ctx: &ToolContext) -> Self {
        let warning = ctx.sandbox.marker_warning.clone();
        let events = ctx.events.clone();
        Self::watch(marker, move || {
            warning.report(Self::warning(), |message| {
                events
                    .as_ref()
                    .is_some_and(|tx| tx.send(Event::Warning { message }).is_ok())
            });
        })
    }

    pub fn warning() -> String {
        crate::text::command_marker()
    }

    fn watch(
        marker: io::Result<platform::Marker>,
        report: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        if marker.is_err() {
            report();
        }
        Self {
            marker,
            #[cfg(target_os = "macos")]
            report: Some(Box::new(report)),
        }
    }

    /// Included in the session's protected paths.
    #[cfg(target_os = "macos")]
    pub fn directory() -> Option<std::path::PathBuf> {
        let dir = platform::directory();
        platform::prepare(&dir).ok()?;
        Some(dir)
    }

    pub fn error(&self) -> Option<&io::Error> {
        self.marker.as_ref().err()
    }

    /// Only call for a PID supplied by the OS while walking our own ancestors.
    pub fn active(pid: u32) -> bool {
        platform::active(pid)
    }
}

#[cfg(target_os = "macos")]
impl Drop for Activity {
    fn drop(&mut self) {
        if let (Ok(marker), Some(report)) = (&self.marker, &self.report)
            && !marker.intact()
        {
            report();
        }
    }
}

#[cfg(target_os = "macos")]
#[path = "activity/macos.rs"]
mod platform;

#[cfg(all(unix, not(target_os = "macos")))]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_warning_is_delivered_to_the_session_once() {
        let mut agent = ToolContext::new(".".into(), ".".into());
        let (inner, mut progress) = tokio::sync::mpsc::unbounded_channel();
        agent.events = Some(inner);
        let warning = &agent.sandbox.marker_warning;
        let (old, closed) = tokio::sync::mpsc::unbounded_channel();
        warning.session(&old);
        drop(closed);
        let fail = || Activity::for_command(Err(io::ErrorKind::AddrInUse.into()), &agent);
        drop(fail());
        let (live, mut events) = tokio::sync::mpsc::unbounded_channel();
        warning.session(&live);
        drop(fail());
        drop(fail());
        let Event::Warning { message } = events.try_recv().unwrap() else {
            panic!("expected a warning");
        };
        assert_eq!(message, Activity::warning());
        assert!(events.try_recv().is_err());
        assert!(progress.try_recv().is_err());
    }

    #[test]
    fn concurrent_commands_share_one_marker_warning() {
        let mut ctx = ToolContext::new(".".into(), ".".into());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        ctx.events = Some(tx);
        for id in ["first", "second"] {
            let error = io::ErrorKind::AddrInUse.into();
            let _guard = Activity::for_command(Err(error), &ctx.for_call(id));
        }
        assert!(matches!(rx.try_recv(), Ok(Event::Warning { .. })));
        assert!(rx.try_recv().is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn private_socket_lifetime_and_identity() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mut ctx = ToolContext::new(".".into(), ".".into());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        ctx.events = Some(tx);
        let marker = platform::mark(std::process::id()).unwrap();
        let path = marker.path.clone();
        let dir = path.parent().unwrap().symlink_metadata().unwrap();
        assert!(dir.is_dir());
        assert_eq!(dir.uid(), rustix::process::geteuid().as_raw());
        assert_eq!(dir.permissions().mode() & 0o777, 0o700);
        let guard = Activity::for_command(Ok(marker), &ctx);
        let saved = path.with_extension("saved");
        std::fs::rename(&path, &saved).unwrap();
        std::fs::write(&path, "other").unwrap();
        drop(guard);
        assert!(matches!(rx.try_recv(), Ok(Event::Warning { .. })));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "other");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(saved).unwrap();
    }
}
