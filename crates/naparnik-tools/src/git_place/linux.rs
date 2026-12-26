//! One bounded snapshot of the Linux mount namespace for the settings and all their includes.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use naparnik_core::sandbox::bwrap::mountinfo::unescape;

const LIMIT: usize = 1024 * 1024;

#[derive(Debug, Default)]
pub(super) struct Table {
    remote: HashMap<u64, bool>,
    points: HashMap<PathBuf, u64>,
    #[cfg(all(test, target_os = "linux"))]
    devices: HashMap<u64, u64>,
}

impl Table {
    /// A partial table cannot tell which mount covers a path.
    pub(super) fn read(input: impl Read) -> Self {
        let mut bytes = Vec::new();
        let read = input.take(LIMIT as u64 + 1).read_to_end(&mut bytes);
        if read.is_err() || bytes.len() > LIMIT {
            return Self::default();
        }
        Self::parse(&String::from_utf8_lossy(&bytes)).unwrap_or_default()
    }

    fn parse(text: &str) -> Option<Self> {
        let mut table = Self::default();
        for line in text.lines() {
            let mut fields = line.split(' ');
            let id = fields.next()?.parse().ok()?;
            let point = fields.nth(3).filter(|point| point.starts_with('/'))?;
            fields.next()?; // mount options
            fields.find(|field| *field == "-")?;
            let kind = fields.next().filter(|name| !name.is_empty())?;
            fields.nth(1)?; // source and superblock options
            table.remote.insert(id, remote(kind));
            table.points.insert(PathBuf::from(unescape(point)), id);
        }
        Some(table)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn allows(&self, path: &Path, projects: &[PathBuf]) -> bool {
        use std::os::unix::fs::MetadataExt as _;

        #[cfg(test)]
        if !self.devices.is_empty() {
            let id = |path: &Path| self.at(path);
            let device = |path: &Path| self.devices.get(&id(path)?).copied();
            return self.near(path, projects, id, device);
        }
        self.near(path, projects, mount_id, |path| {
            path.metadata().ok().map(|meta| meta.dev())
        })
    }

    /// The deepest mount point on the canonical path, the last entry there as in bwrap.
    fn at(&self, path: &Path) -> Option<u64> {
        path.ancestors().find_map(|p| self.points.get(p).copied())
    }

    /// Prefer the kernel's mount ID. Several mounts of one file system can share a device number.
    pub(super) fn near(
        &self,
        path: &Path,
        projects: &[PathBuf],
        id: impl Fn(&Path) -> Option<u64>,
        device: impl Fn(&Path) -> Option<u64>,
    ) -> bool {
        let mount = |path: &Path| id(path).or_else(|| self.at(path));
        if let Some(here) = mount(path)
            && (self.remote.get(&here) == Some(&false)
                || projects.iter().any(|project| mount(project) == Some(here)))
        {
            return true;
        }
        device(path)
            .is_some_and(|here| projects.iter().any(|project| device(project) == Some(here)))
    }
}

/// File servers, distributed file systems and FUSE clients. For FUSE, the block driver
/// (including ntfs-3g) and the local encryption layers work on local data. Require a
/// project on the same file system for FUSE drivers without a known local subtype.
fn remote(kind: &str) -> bool {
    match kind {
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "9p" => true,
        "ceph" | "glusterfs" | "afs" | "lustre" => true,
        "fuseblk" | "fuse.ntfs-3g" | "fuse.gocryptfs" | "fuse.encfs" => false,
        name => name == "fuse" || name.starts_with("fuse."),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn mount_id(path: &Path) -> Option<u64> {
    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

    let mask = StatxFlags::MNT_ID;
    let info = statx(CWD, path, AtFlags::empty(), mask).ok()?;
    (info.stx_mask & mask.bits() != 0).then_some(info.stx_mnt_id)
}

#[cfg(test)]
mod tests;
