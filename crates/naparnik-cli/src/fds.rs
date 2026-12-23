//! Descriptors the program inherited never reach its children.
//!
//! A parent may leave descriptors open without `FD_CLOEXEC` (a CI runner -> bash -> cargo test
//! chain can leave two pipes open). A child keeps every such descriptor across `exec`, so
//! without this the program would hand them on to every command it runs (under Seatbelt or bwrap
//! too: neither closes inherited descriptors), every MCP server, the `/diff` git and the sandbox
//! probes.
//!
//! So `main` closes every descriptor above stderr right after [`crate::keypipe::start`] (which has
//! read and closed the key pipe of the restart by then) and before the runtime starts any thread.
//! Closing rather than setting `FD_CLOEXEC`: `unsafe` is forbidden in every crate
//! (`scripts/layers.txt`), `fcntl` of nix takes only an `AsFd`, and a borrowed descriptor made
//! from a bare number needs `unsafe`; `nix::unistd::close` takes the number. The program itself
//! never uses an inherited descriptor, so closing costs nothing but one thing: a path
//! `/dev/fd/<n>` (a shell's process substitution `<(...)`) given to the program as a file no
//! longer opens. Closing by number is sound here: nothing in this process owns those
//! descriptors yet (std opens none of its own before `main`; nothing before the call keeps one).
//!
//! The descriptors are listed from `/proc/self/fd` (Linux) or `/dev/fd` (macOS, and Linux when
//! `/proc` is missing); when neither can be listed, every number below [`FALLBACK_LIMIT`] is
//! closed. The listing's own directory descriptor is in the list and is already closed when the
//! list is used; its `close` fails and is ignored, like every failed `close` here.
//!
//! Windows: nothing is closed. std creates its own handles non-inheritable and starts a child with
//! handle inheritance on, so a handle that the program's parent made inheritable and passed down
//! stays inheritable and reaches the children too. A command in the Windows sandbox gets only its
//! three standard handles (`naparnik_winsandbox::run`).

#[cfg(unix)]
use std::os::fd::RawFd;

/// The highest descriptor number + 1 that the fallback closes when no listing is available.
#[cfg(unix)]
const FALLBACK_LIMIT: RawFd = 1 << 16;

/// Closes every descriptor above stderr. Call only while the process is single-threaded and
/// owns no descriptor of its own (the start of `main`).
#[cfg(unix)]
pub fn close_inherited() {
    let fds = ["/proc/self/fd", "/dev/fd"]
        .into_iter()
        .find_map(listed)
        .unwrap_or_else(|| (0..FALLBACK_LIMIT).collect());
    for fd in above_stderr(fds) {
        // A failure (the listing's own descriptor, already closed) changes nothing.
        let _ = nix::unistd::close(fd);
    }
}

/// Windows: nothing to do (see the module documentation).
#[cfg(not(unix))]
pub fn close_inherited() {}

/// The descriptor numbers in a `/proc/self/fd`-like directory; `None` when it cannot be read
/// whole or lists nothing (stdin, stdout and stderr are always open, so it is not the table).
#[cfg(unix)]
fn listed(dir: &str) -> Option<Vec<RawFd>> {
    let names = std::fs::read_dir(dir)
        .ok()?
        .map(|entry| entry.map(|e| e.file_name()))
        .collect::<std::io::Result<Vec<_>>>()
        .ok()?;
    let fds: Vec<RawFd> = names
        .iter()
        .filter_map(|name| name.to_str()?.parse().ok())
        .collect();
    (!fds.is_empty()).then_some(fds)
}

/// The numbers to close: above stderr, each once.
#[cfg(unix)]
fn above_stderr(mut fds: Vec<RawFd>) -> Vec<RawFd> {
    fds.retain(|&fd| fd > 2);
    fds.sort_unstable();
    fds.dedup();
    fds
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn stdin_stdout_and_stderr_stay() {
        assert_eq!(above_stderr(vec![0, 1, 2, 5, 3, 5, 200]), vec![3, 5, 200]);
        assert!(above_stderr(vec![2, 1, 0]).is_empty());
    }

    #[test]
    fn the_descriptor_table_is_listed() {
        let fds = ["/proc/self/fd", "/dev/fd"]
            .into_iter()
            .find_map(listed)
            .expect("no descriptor listing");
        for fd in [0, 1, 2] {
            assert!(fds.contains(&fd), "{fd} missing in {fds:?}");
        }
    }

    #[test]
    fn a_missing_directory_lists_nothing() {
        assert_eq!(listed("/nonexistent-naparnik-fd-dir"), None);
    }
}
