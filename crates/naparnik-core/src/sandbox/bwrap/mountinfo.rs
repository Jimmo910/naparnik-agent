//! The mount flags of the file system that holds a directory, from `/proc/self/mountinfo`
//! (proc(5), "/proc/pid/mountinfo"). bwrap keeps the flags of a bind's source (`ro`, `noexec`),
//! so the session's private `/tmp` made on such a file system would be read-only, or no program
//! could be started from it (the session's directory is in the program's data directory, which
//! may lie on another file system than the host's `/tmp`).

use std::fs;
use std::path::{Path, PathBuf};

/// Where the kernel lists the mounts of this process (Linux).
pub const MOUNTINFO: &str = "/proc/self/mountinfo";

/// What is wrong with the file system of a directory for the private `/tmp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountProblem {
    /// Mounted read-only.
    ReadOnly,
    /// Mounted `noexec`.
    NoExec,
}

/// The problem of the mount that holds `dir` (canonical), read from [`MOUNTINFO`]; `None` when
/// there is none or the list cannot be read (not Linux).
pub fn problem(dir: &Path) -> Option<MountProblem> {
    let text = fs::read_to_string(MOUNTINFO).ok()?;
    problem_in(&text, dir)
}

/// [`problem`] in the text of a mountinfo file.
pub fn problem_in(mountinfo: &str, dir: &Path) -> Option<MountProblem> {
    let options = options_for(mountinfo, dir)?;
    if options.iter().any(|o| o == "ro") {
        Some(MountProblem::ReadOnly)
    } else if options.iter().any(|o| o == "noexec") {
        Some(MountProblem::NoExec)
    } else {
        None
    }
}

/// The per-mount options and the super-block options of the mount that holds `path`: the line
/// whose mount point is the deepest ancestor of `path` (or `path`), the last such line when
/// mounts are stacked on one point. Line format (proc(5)): `id parent major:minor root
/// mount-point options [optional fields...] - fstype source super-options`.
pub fn options_for(mountinfo: &str, path: &Path) -> Option<Vec<String>> {
    let mut best: Option<(usize, Vec<String>)> = None;
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let (Some(point), Some(per_mount)) = (fields.get(4), fields.get(5)) else {
            continue;
        };
        let point = PathBuf::from(unescape(point));
        if !path.starts_with(&point) {
            continue;
        }
        let depth = point.components().count();
        let mut options: Vec<String> = per_mount.split(',').map(str::to_owned).collect();
        let super_options = fields
            .iter()
            .skip(6)
            .position(|field| *field == "-")
            .and_then(|at| fields.get(6 + at + 3));
        if let Some(more) = super_options {
            options.extend(more.split(',').map(str::to_owned));
        }
        if best.as_ref().is_none_or(|(deepest, _)| depth >= *deepest) {
            best = Some((depth, options));
        }
    }
    best.map(|(_, options)| options)
}

/// The mount points of a mountinfo file strictly under `dir` (so that a walk of `dir` can stay
/// off them without looking at them: `stat` of a dead NFS mount point may hang).
pub fn mount_points_under(mountinfo: &str, dir: &Path) -> Vec<PathBuf> {
    mountinfo
        .lines()
        .filter_map(|line| line.split(' ').nth(4))
        .map(|point| PathBuf::from(unescape(point)))
        .filter(|point| point != dir && point.starts_with(dir))
        .collect()
}

/// A mountinfo field with its octal escapes (`\040` space, `\011` tab, `\012` newline, `\134`
/// backslash) decoded.
pub fn unescape(field: &str) -> String {
    String::from_utf8_lossy(&unescape_bytes(field.as_bytes())).into_owned()
}

/// Decode a mountinfo field, preserving the original bytes of a Linux file name.
pub fn unescape_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let code = bytes
            .get(i + 1..i + 4)
            .filter(|_| bytes[i] == b'\\')
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let Some(code) = code {
            out.push(code);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw,errors=remount-ro
30 22 0:25 / /run rw,nosuid,nodev,noexec shared:5 - tmpfs tmpfs rw,mode=755
31 30 0:26 / /run/user/1000 rw,nosuid,nodev shared:6 - tmpfs tmpfs rw,mode=700
40 22 8:2 / /mnt/ro\\040disk ro,relatime - ext4 /dev/sdb1 ro
41 22 8:3 / /mnt/sb rw,relatime - squashfs /dev/loop0 ro
50 22 0:40 / /data rw,relatime - ext4 /dev/sdc1 rw
51 22 0:41 / /data rw,noexec,relatime master:3 - ext4 /dev/sdd1 rw
";

    #[test]
    fn the_deepest_and_last_mount_decides() {
        let at = |p: &str| problem_in(SAMPLE, Path::new(p));
        assert_eq!(at("/home/u/.local/share/naparnik"), None);
        assert_eq!(at("/run/lock/x"), Some(MountProblem::NoExec));
        assert_eq!(at("/run/user/1000/naparnik"), None);
        assert_eq!(at("/run/user/10000"), Some(MountProblem::NoExec));
        assert_eq!(at("/mnt/ro disk/data"), Some(MountProblem::ReadOnly));
        assert_eq!(at("/mnt/sb/data"), Some(MountProblem::ReadOnly));
        assert_eq!(at("/data/naparnik"), Some(MountProblem::NoExec));
        assert_eq!(problem_in("garbage\n\n", Path::new("/x")), None);
    }

    #[test]
    fn mount_points_under_a_directory() {
        assert_eq!(
            mount_points_under(SAMPLE, Path::new("/run")),
            [PathBuf::from("/run/user/1000")]
        );
        assert_eq!(
            mount_points_under(SAMPLE, Path::new("/mnt")),
            [PathBuf::from("/mnt/ro disk"), PathBuf::from("/mnt/sb")]
        );
        assert!(mount_points_under("garbage\n", Path::new("/run")).is_empty());
    }

    #[test]
    fn escapes_are_decoded() {
        assert_eq!(unescape("/a\\040b\\011c\\134d"), "/a b\tc\\d");
        assert_eq!(unescape("/plain\\x"), "/plain\\x");
    }
}
