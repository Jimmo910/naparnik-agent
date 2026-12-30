//! Session data keyed by the support file in the dump.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use super::{Support, SupportLock, edt, input_parts, occupied, read, shared};

#[derive(Debug, Default)]
pub(super) struct Data {
    files: HashMap<PathBuf, Cached>,
    pub(super) maps: HashMap<PathBuf, Arc<shared::Cache>>,
}

#[derive(Debug)]
struct Cached {
    source: PathBuf,
    /// None while the source cannot be examined as a regular file.
    stamp: Option<(u64, Option<SystemTime>)>,
    support: Arc<Support>,
}

impl SupportLock {
    /// A background patch finished. Keep the known paths and read their contents anew.
    pub fn refresh_after_patch(&self) {
        self.memory().data = Data::default();
    }

    /// Resolved targets have just been written. Invalidate by name even if the source
    /// has kept its size and time. This runs on the engine task without disk access.
    pub(crate) fn written(&self, files: &[PathBuf]) {
        if files.iter().any(|file| input_parts(file).is_some()) {
            self.refresh_after_patch();
            return;
        }
        let mut memory = self.memory();
        let Data { files: known, maps } = &mut memory.data;
        known.retain(|path, entry| {
            let changed = files.contains(&entry.source);
            if changed {
                maps.remove(path);
            }
            !changed
        });
    }

    pub(super) fn support(&self, path: &Path) -> Arc<Support> {
        self.remember_input(path);
        let resolved = path.canonicalize();
        self.support_at(path, resolved.as_deref().unwrap_or(path))
    }

    /// The name in the dump selects the format. Check source, size and time on each lookup.
    pub(super) fn support_at(&self, path: &Path, source: &Path) -> Arc<Support> {
        let stamp = match fs::metadata(source) {
            Ok(meta) if meta.is_file() => Some((meta.len(), meta.modified().ok())),
            Err(e) if e.kind() == ErrorKind::NotFound && !occupied(path) => {
                return Arc::new(Support::Absent);
            }
            _ => None,
        };
        let mut memory = self.memory();
        let data = &mut memory.data;
        if let Some(known) = data.files.get(path)
            && known.source == source
            && known.stamp == stamp
        {
            return Arc::clone(&known.support);
        }
        let support = Arc::new(match stamp {
            Some(_) => read(source, path.ends_with(edt::DISTR)),
            None => Support::Unknown,
        });
        let entry = Cached {
            source: source.to_owned(),
            stamp,
            support: Arc::clone(&support),
        };
        data.maps.remove(path);
        data.files.insert(path.to_owned(), entry);
        support
    }
}
