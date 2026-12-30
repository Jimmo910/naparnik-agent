//! One bounded snapshot of the Linux mount namespace for the settings and all their includes.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use naparnik_core::sandbox::bwrap::mountinfo::unescape_bytes;

use crate::git_settings::SettingsError;

const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Local,
    Network,
    Autofs,
    Unknown,
}

#[derive(Debug, Default)]
pub(super) struct Table {
    kinds: HashMap<u64, Kind>,
    /// The process root can lie on a mount that is absent from the snapshot.
    root: Option<u64>,
    /// At each mount point, the mount reached from each parent ID.
    points: HashMap<Vec<u8>, HashMap<u64, u64>>,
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
        Self::parse(&bytes).unwrap_or_default()
    }

    fn parse(bytes: &[u8]) -> Option<Self> {
        let number = |field| std::str::from_utf8(field).ok()?.parse::<u64>().ok();
        let mut table = Self::default();
        let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        for line in bytes.split(|&b| b == b'\n') {
            let mut fields = line.split(|&b| b == b' ');
            let id = number(fields.next()?)?;
            let parent = number(fields.next()?)?;
            let point = fields.nth(2).filter(|point| point.starts_with(b"/"))?;
            fields.next()?; // mount options
            fields.find(|field| *field == b"-")?;
            let kind = fields.next().filter(|name| !name.is_empty())?;
            fields.nth(1)?; // source and superblock options
            let kind = std::str::from_utf8(kind)
                .map(classify)
                .unwrap_or(Kind::Unknown);
            table.insert(id, parent, unescape_bytes(point), kind)?;
        }
        table.root = table.process_root();
        Some(table)
    }

    fn insert(&mut self, id: u64, parent: u64, point: Vec<u8>, kind: Kind) -> Option<()> {
        if id == 0 || self.kinds.insert(id, kind).is_some() {
            return None;
        }
        // The root's parent can be the root itself or a mount outside the process root.
        let parent = if id == parent { 0 } else { parent };
        let layers = self.points.entry(point).or_default();
        layers.insert(parent, id).is_none().then_some(())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn check(
        &self,
        path: &Path,
        projects: &[PathBuf],
        through: bool,
    ) -> Result<(), SettingsError> {
        use std::os::unix::fs::MetadataExt as _;

        #[cfg(test)]
        if !self.devices.is_empty() {
            let id = |path: &Path| self.at(path);
            let device = |path: &Path| self.devices.get(&id(path)?).copied();
            return self.check_with(path, projects, through, id, device);
        }
        self.check_with(path, projects, through, mount_id, |path| {
            path.metadata().ok().map(|meta| meta.dev())
        })
    }

    /// If the parent of the mount at / also has a child elsewhere, the process
    /// root lies on that unlisted parent. All missing parents must agree.
    fn process_root(&self) -> Option<u64> {
        let mut missing = self
            .points
            .values()
            .flat_map(|layers| layers.keys())
            .filter(|id| !self.kinds.contains_key(*id))
            .copied();
        let parent = missing.next()?;
        let mut root = self
            .points
            .get(b"/".as_slice())
            .and_then(|m| m.get(&parent));
        for other in missing {
            if other != parent {
                return None;
            }
            root = None;
        }
        Some(root.copied().unwrap_or(parent))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn covered_root(&self) -> bool {
        self.points
            .get(b"/".as_slice())
            .is_some_and(|layers| self.root.is_none_or(|root| layers.contains_key(&root)))
    }

    /// Absolute paths start on the process root. Follow stacks below it only.
    fn at(&self, path: &Path) -> Option<u64> {
        let mut visible = self.root?;
        let points: Vec<_> = path
            .ancestors()
            .take_while(|p| p.parent().is_some())
            .filter_map(|p| self.points.get(p.as_os_str().as_encoded_bytes()))
            .collect();
        for layers in points.into_iter().rev() {
            while let Some(&id) = layers.get(&visible) {
                visible = id;
            }
        }
        self.kinds.contains_key(&visible).then_some(visible)
    }

    /// Prefer the kernel's mount ID. Several mounts of one file system can share a device number.
    fn check_with(
        &self,
        path: &Path,
        projects: &[PathBuf],
        through: bool,
        id: impl Fn(&Path) -> Option<u64>,
        device: impl Fn(&Path) -> Option<u64>,
    ) -> Result<(), SettingsError> {
        let here = id(path).or_else(|| self.at(path));
        let kind = here
            .and_then(|id| self.kinds.get(&id))
            .copied()
            .unwrap_or(Kind::Unknown);
        if kind == Kind::Local || (kind == Kind::Autofs && through) {
            return Ok(());
        }
        // The autofs trigger can lead to several file systems. Compare the resolved devices.
        if kind != Kind::Autofs
            && let Some(here) = here
            && projects
                .iter()
                .any(|p| id(p).or_else(|| self.at(p)) == Some(here))
        {
            return Ok(());
        }
        if device(path)
            .is_some_and(|here| projects.iter().any(|project| device(project) == Some(here)))
        {
            return Ok(());
        }
        match kind {
            Kind::Network => Err(SettingsError::Network(path.to_owned())),
            _ => Err(SettingsError::UnknownDisk(path.to_owned())),
        }
    }
}

/// File servers, cluster file systems and FUSE subtypes from mountinfo.
fn classify(kind: &str) -> Kind {
    match kind {
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "9p" | "coda" | "ncpfs" => Kind::Network,
        "ceph" | "glusterfs" | "afs" | "lustre" | "beegfs" | "gpfs" | "panfs" | "wekafs"
        | "orangefs" | "pvfs2" | "ocfs2" | "gfs2" => Kind::Network,
        "autofs" => Kind::Autofs,
        "fuse.sshfs" | "fuse.glusterfs" | "fuse.s3fs" => Kind::Network,
        "fuseblk" | "fuse.ntfs-3g" | "fuse.ext2" | "fuse.apfs" | "fuse.gocryptfs"
        | "fuse.encfs" | "fuse.cryfs" | "fuse.securefs" => Kind::Local,
        name if name == "fuse" || name.starts_with("fuse.") => Kind::Unknown,
        _ => Kind::Local,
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
