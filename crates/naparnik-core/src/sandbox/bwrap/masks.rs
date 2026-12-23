//! The socket masks without the network ([`super::SOCKET_MASKS`]) when a write root lies inside
//! one: `TMPDIR` under the per-user runtime directory (`/run/user/<uid>/tmp`). Masking the
//! whole directory would hide the write root too, and skipping the mask left the session bus,
//! the agents and the editors' sockets next to it reachable. So the mask is applied around the
//! write roots: every entry of the masked directory, and of each directory on the way down to a
//! write root, that is not itself on that way is hidden; the write roots stay as they are.
//!
//! Linux checks a socket's own inode permission on `connect`, not the read-only flag of the
//! mount it is reached through; shown by the test's own listener under a read-only path.
//! The filter of [`super::seccomp`] closes every such socket, the masks are the second layer: the
//! sockets this process knows of are hidden too ([`from_env`]): the ones named by its own `TMUX`,
//! `TMUX_TMPDIR`, `SCREENDIR`, `NVIM`, `NVIM_LISTEN_ADDRESS`, `KITTY_LISTEN_ON`,
//! `EMACS_SERVER_FILE`, and
//! `~/.screen`, the directories of the desktop container engines in the home directory
//! ([`HOME_SOCKET_DIRS`]), and every socket file found right before each command in the system's
//! runtime directory `/run` (`/var/run` is a link to it): [`sockets_in`], so that a service started
//! after the fixed list was written (a database, libvirt, snapd, a container engine) is not
//! reachable either; and the sockets in the write roots ([`in_write_roots`]). Any other socket
//! under a visible path (the home directory, `/var/lib`) is closed by the filter only.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use super::{BwrapMounts, PRIVATE_DIRS, hide};
use crate::sandbox::{ProjectScan, SandboxPolicy};

/// Hides `mask` (existing, canonical) in `mounts`, or, when write roots lie inside it, everything
/// in it but the way to them.
pub fn apply(mounts: &mut BwrapMounts, mask: PathBuf) {
    let inside: Vec<PathBuf> = mounts
        .write_roots
        .iter()
        .filter(|root| root.starts_with(&mask))
        .cloned()
        .collect();
    if inside.is_empty() {
        hide(mounts, mask);
    } else {
        around(mounts, &mask, &inside);
    }
}

/// Hides the entries of `dir` that are not on the way to one of `roots` (all inside `dir` or
/// equal to it), and goes down that way. A symlink entry is hidden at its target when that lies
/// in `dir` and holds no write root; one pointing elsewhere is left (what it reaches is
/// reachable by its own path anyway).
fn around(mounts: &mut BwrapMounts, dir: &Path, roots: &[PathBuf]) {
    if roots.iter().any(|root| root == dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_link = entry.file_type().is_ok_and(|kind| kind.is_symlink());
        if !is_link && roots.iter().any(|root| root.starts_with(&path)) {
            around(mounts, &path, roots);
            continue;
        }
        let Ok(target) = fs::canonicalize(&path) else {
            continue;
        };
        let holds_root = roots.iter().any(|root| root.starts_with(&target));
        if (!is_link || target.starts_with(dir)) && !holds_root {
            hide(mounts, target);
        }
    }
}

/// Where socket files are looked for before each command without the network ([`sockets_in`]).
pub const RUNTIME_SOCKET_DIRS: &[&str] = &["/run"];

/// Directories of the home directory that hold the sockets of desktop container engines (Docker
/// Desktop, Rancher Desktop, Colima, Lima): with access to one a command could start a container
/// with the host's files. Masked whole without the network.
pub const HOME_SOCKET_DIRS: &[&str] = &[
    ".docker/desktop",
    ".docker/run",
    ".rd",
    ".colima",
    ".config/colima",
    ".lima",
];

/// Entries looked at under each directory given to [`sockets_in`], at most, and how deep it goes.
const MAX_RUNTIME_ENTRIES: usize = 5_000;
const MAX_RUNTIME_DEPTH: usize = 6;
/// Sockets returned by one [`sockets_in`], at most (each costs a mount).
pub const MAX_RUNTIME_SOCKETS: usize = 500;

/// The socket files under `dirs` (canonical; symlinks are not followed, directories equal to one
/// of `masked` are not entered: they are hidden anyway; a mask around one of `dirs` does not count
/// for that one: [`apply`] leaves a write root inside a mask open; nor are directories with the
/// sticky bit such as `/run/lock`, where any user makes and removes files at any time: a socket
/// that vanishes between this walk and bwrap's mount would make bwrap fail the command; nor other
/// file systems mounted inside (a mount point found in the process's mountinfo is not even
/// looked at, a directory on another device than its walk's start is not entered:
/// `/run/media/<user>/<disk>`, `/run/host` of toolbox, a dead NFS mount), at most
/// [`MAX_RUNTIME_SOCKETS`] in all, within [`MAX_RUNTIME_ENTRIES`] entries and [`MAX_RUNTIME_DEPTH`]
/// levels for each of `dirs`, so that a big one leaves the others theirs; past those the rest is
/// not looked at (README: a best effort, not a guarantee).
/// Unreadable directories are skipped: their sockets cannot be reached through them either. A
/// socket whose path is not valid UTF-8 is left out: bwrap is given only UTF-8 paths, and one
/// such mask would refuse every command (`path_arg` of the backend).
#[cfg(unix)]
pub fn sockets_in(dirs: &[PathBuf], masked: &[PathBuf]) -> Vec<PathBuf> {
    let canonical = |paths: &[PathBuf]| -> Vec<PathBuf> {
        let paths = paths.iter().filter_map(|p| fs::canonicalize(p).ok());
        paths.collect()
    };
    let masked = canonical(masked);
    let mountinfo = fs::read_to_string(super::mountinfo::MOUNTINFO).unwrap_or_default();
    let mut found = Vec::new();
    for root in canonical(dirs) {
        let mut closed = super::mountinfo::mount_points_under(&mountinfo, &root);
        closed.extend(masked.iter().filter(|m| !root.starts_with(m)).cloned());
        sockets_under(&root, &closed, &mut found);
    }
    found
}

/// Adds the sockets under `root` to `found`, without entering the directories `closed`.
#[cfg(unix)]
fn sockets_under(root: &Path, closed: &[PathBuf], found: &mut Vec<PathBuf>) {
    use std::os::unix::fs::MetadataExt;
    let Ok(dev) = fs::metadata(root).map(|m| m.dev()) else {
        return;
    };
    let mut seen = 0usize;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_RUNTIME_ENTRIES || found.len() >= MAX_RUNTIME_SOCKETS {
                return;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            note_socket(kind, &path, found);
            if kind.is_dir()
                && depth + 1 < MAX_RUNTIME_DEPTH
                && !closed.contains(&path)
                && enter(&entry, dev)
            {
                stack.push((path, depth + 1));
            }
        }
    }
}

/// The directory `entry` is on the device `dev` and has no sticky bit (`/run/lock`,
/// `/tmp`-like).
#[cfg(unix)]
fn enter(entry: &fs::DirEntry, dev: u64) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    entry
        .metadata()
        .is_ok_and(|m| m.permissions().mode() & 0o1000 == 0 && m.dev() == dev)
}

/// No socket files outside Unix.
#[cfg(not(unix))]
pub fn sockets_in(_dirs: &[PathBuf], _masked: &[PathBuf]) -> Vec<PathBuf> {
    Vec::new()
}

/// `kind` is a socket file.
#[cfg(unix)]
fn is_socket(kind: fs::FileType) -> bool {
    use std::os::unix::fs::FileTypeExt;
    kind.is_socket()
}

/// No socket files outside Unix.
#[cfg(not(unix))]
fn is_socket(_kind: fs::FileType) -> bool {
    false
}

/// Adds `path` to `found` when its `kind` is a socket, under the same rules as [`sockets_in`]: at
/// most [`MAX_RUNTIME_SOCKETS`], only a path in UTF-8.
pub fn note_socket(kind: fs::FileType, path: &Path, found: &mut Vec<PathBuf>) {
    if is_socket(kind) && found.len() < MAX_RUNTIME_SOCKETS && path.to_str().is_some() {
        found.push(path.to_path_buf());
    }
}

/// The socket files in the write roots of `policy`: those `scan` found in the project
/// and the directories added to it that are still sockets (the scan is cached: a file that took such a place stays visible), and those of a
/// [`sockets_in`] of the other write roots (`TMPDIR`, `[sandbox] writable`) but for the project,
/// `masked` and the host's `/tmp` and `/var/tmp`, which commands do not see.
pub fn in_write_roots(
    policy: &SandboxPolicy,
    scan: &ProjectScan,
    masked: &[PathBuf],
) -> Vec<PathBuf> {
    let still = |path: &&PathBuf| {
        path.symlink_metadata()
            .is_ok_and(|m| is_socket(m.file_type()))
    };
    let mut out: Vec<PathBuf> = scan.sockets.iter().filter(still).cloned().collect();
    let private = |root: &PathBuf| PRIVATE_DIRS.iter().any(|(_, dir)| root == Path::new(dir));
    let others: Vec<PathBuf> = policy
        .write_roots
        .iter()
        .filter(|root| !private(root) && policy.project_of(root).is_none())
        .cloned()
        .collect();
    let mut skipped = masked.to_vec();
    skipped.extend(policy.project_roots().cloned());
    out.extend(sockets_in(&others, &skipped));
    out
}

/// Variables whose value names a socket of a server outside the sandbox (`TMUX`: the socket
/// before the first comma; `KITTY_LISTEN_ON`: after `unix:`), or a file with its address and key
/// (`EMACS_SERVER_FILE`).
pub const SOCKET_VARS: &[&str] = &[
    "TMUX",
    "NVIM",
    "NVIM_LISTEN_ADDRESS",
    "KITTY_LISTEN_ON",
    "EMACS_SERVER_FILE",
];

/// The extra masks without the network for this process's environment (`lookup` reads one
/// variable) and home directory, for a session with `write_roots` (canonical): for each socket
/// of [`SOCKET_VARS`] its directory, or the socket alone when that directory is `/` or holds the
/// home directory or a write root (hiding it would hide them too); every `tmux-*` directory in
/// `TMUX_TMPDIR`; `SCREENDIR`; `~/.screen`; [`HOME_SOCKET_DIRS`]. Only absolute paths; whether
/// they exist is checked when a command is wrapped.
pub fn from_env(
    lookup: &dyn Fn(&str) -> Option<OsString>,
    home: Option<&Path>,
    write_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let canonical = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let mut held: Vec<PathBuf> = write_roots.to_vec();
    held.extend(home.map(canonical));
    let mut out = Vec::new();
    for name in SOCKET_VARS {
        let Some(value) = lookup(name) else { continue };
        let value = value.to_string_lossy().into_owned();
        let value = match *name {
            "TMUX" => value.split(',').next().unwrap_or_default().to_owned(),
            "KITTY_LISTEN_ON" => value.strip_prefix("unix:").unwrap_or_default().to_owned(),
            _ => value,
        };
        let socket = PathBuf::from(value);
        if !socket.is_absolute() {
            continue;
        }
        let dir = socket.parent().map(canonical);
        let shared = dir.as_ref().is_none_or(|dir| {
            dir.parent().is_none() || held.iter().any(|path| path.starts_with(dir))
        });
        out.push(if shared {
            socket
        } else {
            dir.unwrap_or(socket)
        });
    }
    if let Some(dir) = lookup("TMUX_TMPDIR").map(PathBuf::from)
        && dir.is_absolute()
        && let Ok(entries) = fs::read_dir(&dir)
    {
        let tmux = |e: &fs::DirEntry| e.file_name().to_string_lossy().starts_with("tmux-");
        out.extend(entries.flatten().filter(tmux).map(|e| e.path()));
    }
    let screen = lookup("SCREENDIR").map(PathBuf::from);
    out.extend(screen.filter(|dir| dir.is_absolute()));
    if let Some(home) = home {
        out.push(home.join(".screen"));
        out.extend(HOME_SOCKET_DIRS.iter().map(|rel| home.join(rel)));
    }
    out
}
