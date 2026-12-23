//! The API key out of the program's exec-time environment.
//!
//! On macOS any process of the same user, a command under Seatbelt included, reads the
//! environment another process was started with (`sysctl` `KERN_PROCARGS2`); no profile rule
//! stops it and `unsetenv` does not clear those strings. On Linux a command without the sandbox
//! reads `/proc/<pid>/environ` of the program the same way. So when the key is in
//! `NAPARNIK_API_KEY`, the program restarts itself at the very start (before the runtime and any
//! thread): the key goes into a pipe, the read end stays open across `exec` (`FD_CLOEXEC`
//! cleared), and the same executable with the same arguments is started in this process (same
//! PID, terminal, process group) without the variable and with [`KEY_FD_VAR`] = the descriptor's
//! number. The new process reads the key once, closes the descriptor and uses the key as if it
//! came from the variable ([`ProgramEnv`]): same precedence, same messages.
//!
//! - No loop: with the marker present the program never restarts (and the restarted process
//!   always has it). If the restart fails, the program goes on with the variable, with a warning.
//! - A bogus marker (not a number, below 3, a closed descriptor, not a pipe, a pipe whose writer
//!   is still open, content that is not one line of printable text) gives no key and never
//!   blocks: the descriptor is opened through `/dev/fd` without blocking, must be a FIFO, and is
//!   read without blocking up to [`MAX_KEY_BYTES`]; it is closed only when it gave a key (`main`
//!   then closes every inherited descriptor anyway, see `crate::fds`).
//! - The descriptor is closed before anything else starts, and the marker is in
//!   `SCRUBBED_ENV`: no command, check, MCP server, `/diff` git or sandbox probe gets either. The
//!   marker stays in the program's own environment (removing it needs `unsafe`), which only a
//!   child started without that scrubbing would inherit.
//! - Only the variable is removed: the other variables of the program's start environment stay
//!   readable to a command on macOS (README, "Известные пробелы").
//!
//! Windows: nothing to do: the variables are in the memory of the process, which the Windows
//! sandbox closes to the commands (`naparnik_winsandbox::protect_this_process`).

use naparnik_core::config::{EnvSource, SystemEnv};
pub use naparnik_core::tool::KEY_FD_VAR;

/// The variable of the key.
pub const KEY_VAR: &str = "NAPARNIK_API_KEY";

/// The key that came through the pipe after the restart. Never printed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct PipedKey(Option<String>);

#[cfg(test)]
impl PipedKey {
    pub(crate) fn fixture(value: &str) -> Self {
        Self(Some(value.to_owned()))
    }
}

impl std::fmt::Debug for PipedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "PipedKey(..)"
        } else {
            "PipedKey(None)"
        })
    }
}

/// The environment of the program: the real one, with `NAPARNIK_API_KEY` from the pipe when the
/// program was restarted.
#[derive(Debug, Clone, Copy)]
pub struct ProgramEnv<'a> {
    pub piped: &'a PipedKey,
    #[cfg(test)]
    pub(crate) key_reads: Option<&'a std::sync::atomic::AtomicUsize>,
}

impl EnvSource for ProgramEnv<'_> {
    fn var(&self, name: &str) -> Option<String> {
        #[cfg(test)]
        if name == KEY_VAR
            && let Some(counter) = self.key_reads
        {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        match &self.piped.0 {
            Some(key) if name == KEY_VAR => Some(key.clone()),
            _ => SystemEnv.var(name),
        }
    }
}

/// What the start found.
#[derive(Debug)]
pub enum Start {
    /// No key in the variable and no marker: nothing to do.
    Plain,
    /// The restarted process: the key from the pipe.
    Received(PipedKey),
    /// The marker is set but gave no key.
    BadMarker(std::io::Error),
    /// The key is in the variable and the restart failed: the program goes on with it.
    NotRestarted(std::io::Error),
}

/// Decides at the start: with the marker, take the key from its descriptor; with the key in the
/// variable, `restart` (which returns only when the restart failed); otherwise nothing.
pub fn start_with(env: &dyn EnvSource, restart: impl FnOnce(&str) -> std::io::Error) -> Start {
    if let Some(marker) = env.var(KEY_FD_VAR) {
        return match receive(&marker) {
            Ok(key) => Start::Received(PipedKey(Some(key))),
            Err(e) => Start::BadMarker(e),
        };
    }
    match env.var(KEY_VAR) {
        Some(key) if !key.trim().is_empty() => Start::NotRestarted(restart(&key)),
        _ => Start::Plain,
    }
}

/// [`start_with`] for the real process: the real environment and [`restart`]. Returns the key
/// for [`ProgramEnv`] and a warning for the user, if any.
pub fn start() -> (PipedKey, Option<String>) {
    match start_with(&SystemEnv, restart) {
        Start::Plain => (PipedKey::default(), None),
        Start::Received(key) => (key, None),
        Start::BadMarker(e) => (
            PipedKey::default(),
            Some(format!("{} ({e})", crate::text::KEY_PIPE_FAILED)),
        ),
        Start::NotRestarted(e) => (PipedKey::default(), restart_warning(&e)),
    }
}

/// The warning when the restart failed (Unix): on macOS a sandboxed command reads the variable,
/// elsewhere a command without the sandbox (`/proc/<pid>/environ`). Windows: none (no restart).
fn restart_warning(e: &std::io::Error) -> Option<String> {
    let readable = if cfg!(target_os = "macos") {
        crate::text::KEY_ENV_READABLE_MACOS
    } else {
        crate::text::KEY_ENV_READABLE_LINUX
    };
    cfg!(unix).then(|| format!("{} ({e}): {readable}", crate::text::KEY_RESTART_FAILED))
}

#[cfg(unix)]
pub use unix::{receive, restart};

#[cfg(not(unix))]
pub fn receive(_marker: &str) -> std::io::Result<String> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

#[cfg(not(unix))]
pub fn restart(_key: &str) -> std::io::Error {
    std::io::Error::from(std::io::ErrorKind::Unsupported)
}

#[cfg(unix)]
mod unix {
    use std::convert::Infallible;
    use std::io::{self, Read as _, Write as _};
    use std::os::fd::{AsRawFd as _, RawFd};
    use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _};
    use std::os::unix::process::CommandExt as _;

    use nix::fcntl::{FcntlArg, FdFlag, OFlag, fcntl};

    use super::{KEY_FD_VAR, KEY_VAR};

    /// The longest key passed through the pipe (a key is about a hundred bytes; the pipe buffer
    /// holds it without a reader).
    pub const MAX_KEY_BYTES: usize = 8 * 1024;
    /// The highest descriptor number a marker may name.
    const MAX_FD: RawFd = 1 << 20;

    fn invalid(what: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, what)
    }

    /// `/dev/fd/<fd>`: the descriptor as a path (macOS: `fdesc`, a duplicate; Linux: the
    /// `/proc/self/fd` link, the same pipe opened again).
    fn dev_fd(fd: RawFd) -> String {
        format!("/dev/fd/{fd}")
    }

    /// Starts this executable again in this process without `NAPARNIK_API_KEY`, the key in an
    /// inherited pipe. Returns only on failure (nothing of the process changed then: the pipe is
    /// closed, the variable is still set).
    pub fn restart(key: &str) -> io::Error {
        match try_restart(key) {
            Ok(never) => match never {},
            Err(e) => e,
        }
    }

    fn try_restart(key: &str) -> io::Result<Infallible> {
        if key.len() > MAX_KEY_BYTES {
            return Err(invalid("key too long"));
        }
        // What the new process would refuse (and so lose) is not sent: the program goes on with
        // the variable, whose key is checked as usual.
        if !looks_like_key(key) {
            return Err(invalid("key is not one line of printable text"));
        }
        let exe = std::env::current_exe()?;
        // Both ends close on exec; the writer is closed before it, so the reader sees the key
        // and then the end of the stream.
        let (reader, mut writer) = io::pipe()?;
        writer.write_all(key.as_bytes())?;
        drop(writer);
        let fd = reader.as_raw_fd();
        reopenable(fd)?;
        fcntl(&reader, FcntlArg::F_SETFD(FdFlag::empty()))?;
        let mut args = std::env::args_os();
        let mut cmd = std::process::Command::new(exe);
        if let Some(arg0) = args.next() {
            cmd.arg0(arg0);
        }
        cmd.args(args)
            .env_remove(KEY_VAR)
            .env(KEY_FD_VAR, fd.to_string());
        let err = cmd.exec();
        drop(reader);
        Err(err)
    }

    /// The descriptor `fd` opened again by its `/dev/fd` path, as the new process will do, and
    /// that duplicate closed unread; it must be a pipe. The new process would lose the key where
    /// that open fails although the descriptor is there (FreeBSD without fdescfs; a security
    /// module such as AppArmor that denies the open of `/proc/self/fd`, which a `stat` passes).
    pub fn reopenable(fd: RawFd) -> io::Result<()> {
        let file = open_dev_fd(fd)?;
        if !file.metadata()?.file_type().is_fifo() {
            return Err(invalid("/dev/fd does not show the pipe"));
        }
        Ok(())
    }

    /// `/dev/fd/<fd>` opened for reading without blocking.
    fn open_dev_fd(fd: RawFd) -> io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_NONBLOCK | OFlag::O_NOCTTY).bits())
            .open(dev_fd(fd))
    }

    /// The key from the descriptor the marker names. The descriptor is closed only when it gave
    /// a key (a pipe read to its end, the content one line of printable text, as the restart
    /// writes it); anything else is left open: the marker may have been inherited by a program
    /// started from a process of this program with an unrelated descriptor under that number.
    /// Never blocks. What cannot be avoided: such an unrelated pipe is read (up to
    /// [`MAX_KEY_BYTES`] and one byte; a pipe cannot be looked into without taking its data).
    pub fn receive(marker: &str) -> io::Result<String> {
        let fd: RawFd = marker
            .trim()
            .parse()
            .ok()
            .filter(|fd| (3..=MAX_FD).contains(fd))
            .ok_or_else(|| invalid("not a descriptor number"))?;
        let file = open_dev_fd(fd)?;
        if !file.metadata()?.file_type().is_fifo() {
            return Err(invalid("not a pipe"));
        }
        let key = read_key(file)?;
        // The original descriptor: inherited, owned by nothing in this process yet (this runs
        // before anything else opens files), so closing it by number is safe.
        nix::unistd::close(fd)?;
        Ok(key)
    }

    /// The whole content of the pipe, read without blocking, when it looks like a key: a writer
    /// still open (no end of stream after the data) means the pipe is not the restart's.
    fn read_key(file: std::fs::File) -> io::Result<String> {
        // On macOS the open above shares the original's file description, whose flags it did
        // not set.
        fcntl(&file, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
        let mut bytes = Vec::new();
        let limit = u64::try_from(MAX_KEY_BYTES).unwrap_or(u64::MAX) + 1;
        file.take(limit).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_KEY_BYTES {
            return Err(invalid("key too long"));
        }
        let key = String::from_utf8(bytes).map_err(|_| invalid("key is not UTF-8"))?;
        if !looks_like_key(&key) {
            return Err(invalid("not a key"));
        }
        Ok(key)
    }

    /// One line of printable text, not blank: line ends only at the start or the end, no control
    /// characters but tabs (a key with `Bearer` and a tab is valid).
    pub fn looks_like_key(text: &str) -> bool {
        let line = text.trim_matches(['\n', '\r']);
        !line.trim().is_empty() && !line.chars().any(|c| c.is_control() && c != '\t')
    }
}

#[cfg(test)]
mod tests;
