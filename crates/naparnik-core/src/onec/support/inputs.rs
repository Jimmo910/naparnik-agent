//! The files a dump reads for its support state.

use std::collections::{BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{EXT, SUPPORT_FILE, Support, SupportLock, edt, occupied};
use crate::permissions::resolve_path;

impl SupportLock {
    /// Match the edit targets to the names used by the project, added directories and cached dumps.
    pub(super) fn linked_inputs(
        &self,
        project: &Path,
        files: &[PathBuf],
        roots: &[PathBuf],
    ) -> Vec<PathBuf> {
        let mut dirs = BTreeSet::from([project.to_owned(), project.join("src")]);
        dirs.extend(roots.iter().cloned());
        for file in files {
            dirs.extend(file.ancestors().skip(1).map(Path::to_owned));
        }
        let mut inputs: BTreeSet<_> = self.memory().files.keys().cloned().collect();
        for dir in dirs {
            let edt = dir.join("Configuration");
            inputs.insert(dir.join(EXT).join(SUPPORT_FILE));
            inputs.insert(edt.join(edt::DISTR));
            inputs.insert(edt.join(SUPPORT_FILE));
        }
        let targets: HashSet<_> = files.iter().map(PathBuf::as_path).collect();
        inputs
            .into_iter()
            .filter(|path| !targets.contains(path.as_path()))
            .filter(|path| source(path).is_some_and(|target| targets.contains(target.as_path())))
            .collect()
    }

    /// Metadata queries use a support file within its own dump, also for a cached answer.
    pub(super) fn support_for_metadata(&self, root: &Path, path: &Path) -> Arc<Support> {
        self.metadata_with(root, path, Path::canonicalize)
    }

    pub(super) fn metadata_with(
        &self,
        root: &Path,
        path: &Path,
        canonical: impl Fn(&Path) -> io::Result<PathBuf>,
    ) -> Arc<Support> {
        let source = canonical(path);
        if let Err(error) = &source
            && error.kind() == io::ErrorKind::NotFound
            && !occupied(path)
        {
            return Arc::new(Support::Absent);
        }
        match (source, canonical(root)) {
            (Ok(source), Ok(dir)) if source.starts_with(&dir) => self.support_at(path, &source),
            #[cfg(windows)]
            (Err(_), _) | (_, Err(_)) if plain_input(root, path) => self.support_at(path, path),
            _ => Arc::new(Support::Unknown),
        }
    }
}

fn source(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    if !dir.is_dir() && !dir.is_symlink() {
        return None;
    }
    if let Ok(target) = path.canonicalize() {
        return Some(target);
    }
    if let Ok(target) = path.read_link() {
        return Some(resolve_path(&target, dir));
    }
    dir.is_symlink().then(|| resolve_path(path, dir))
}

/// Some Windows volumes supply file attributes but no canonical names. Verify each
/// component below the dump using the attributes of the entry itself.
#[cfg(windows)]
fn plain_input(root: &Path, path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    use std::path::Component;

    const REPARSE_POINT: u32 = 0x400;
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut entry = root.to_owned();
    relative.components().all(|part| {
        let Component::Normal(name) = part else {
            return false;
        };
        entry.push(name);
        entry
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_attributes() & REPARSE_POINT == 0)
    })
}
