//! Logical names of edited files in collections that share directories.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::DirEntry;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use super::places::{METADATA_DIRS, is_named, is_part_collection};
use super::{LINK_STEPS, Support, SupportLock, occupied};

const MAX_DIRS: usize = 50_000;

/// Shared by the agents that use this version of the support file.
#[derive(Debug, Default)]
pub(super) struct Cache(Mutex<Option<Index>>);

/// A link is stored under its destination, with its real parent. This lets us recover
/// all names through a linked collection without listing it once per spelling.
#[derive(Debug, Default)]
struct Index {
    links: HashMap<PathBuf, Vec<PathBuf>>,
}

impl SupportLock {
    pub(super) fn shared_objects(
        &self,
        inputs: &BTreeSet<PathBuf>,
        files: &[PathBuf],
        unlisted: &[PathBuf],
    ) -> Result<BTreeSet<PathBuf>, PathBuf> {
        let mut roots = HashSet::new();
        let mut found = BTreeSet::new();
        for input in inputs {
            let Some(root) = input.parent().and_then(Path::parent) else {
                continue;
            };
            if roots.contains(root) || !occupied(input) {
                continue;
            }
            let inside = files.iter().any(|path| path.starts_with(root));
            let failed = unlisted
                .iter()
                .find(|dir| dir.starts_with(root) || in_linked_collection(root, dir));
            if failed.is_none() && !inside && !self.reached(input, root, files) {
                continue;
            }
            if *self.support(input) == Support::Absent {
                continue;
            }
            if let Some(dir) = failed {
                return Err(dir.clone());
            }
            roots.insert(root);
            let cache = self.shared_cache(input).unwrap_or_default();
            let mut index = cache.0.lock().unwrap_or_else(PoisonError::into_inner);
            if index.is_none() {
                *index = Some(self.directory_map(root)?);
            }
            if let Some(index) = &*index {
                index.collect(root, files, unlisted, &mut found)?;
            }
        }
        Ok(found)
    }

    fn shared_cache(&self, input: &Path) -> Option<Arc<Cache>> {
        let memory = self.memory();
        memory
            .files
            .get(input)
            .map(|entry| Arc::clone(&entry.shared))
    }

    /// Check a real path against the destinations we know before starting a walk.
    fn reached(&self, input: &Path, root: &Path, files: &[PathBuf]) -> bool {
        if let Some(cache) = self.shared_cache(input) {
            let index = cache.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(index) = &*index {
                return files.iter().any(|file| index.covers(file));
            }
        }
        files.iter().any(|file| {
            file.ancestors().any(super::object_link) && in_linked_collection(root, file)
        })
    }

    fn directory_map(&self, root: &Path) -> Result<Index, PathBuf> {
        let mut index = Index::default();
        let start = root.canonicalize().map_err(|_| root.to_owned())?;
        if start != root {
            index.links.insert(start.clone(), vec![root.to_owned()]);
        }
        let mut pending = vec![(start, Level::Dump)];
        let mut visited = HashSet::new();
        #[cfg(test)]
        let limit = self.memory().directory_limit.unwrap_or(MAX_DIRS);
        #[cfg(not(test))]
        let limit = MAX_DIRS;
        while let Some((dir, level)) = pending.pop() {
            if !visited.insert(dir.clone()) {
                continue;
            }
            if visited.len() > limit {
                return Err(dir);
            }
            #[cfg(test)]
            {
                self.memory().directory_reads += 1;
            }
            let entries = dir.read_dir().map_err(|_| dir.clone())?;
            for entry in entries {
                let entry = entry.map_err(|_| dir.clone())?;
                index
                    .record(&entry, level, &mut pending)
                    .map_err(|_| dir.clone())?;
            }
        }
        Ok(index)
    }
}

/// A path may start at the real collection outside the dump. Compare the known
/// collection names directly, without enumerating any directory.
fn in_linked_collection(root: &Path, file: &Path) -> bool {
    METADATA_DIRS.iter().any(|name| {
        root.join(name)
            .canonicalize()
            .is_ok_and(|target| file.starts_with(target))
    })
}

#[derive(Clone, Copy)]
enum Level {
    Dump,
    Collection,
    Object,
}

impl Level {
    fn child(self, path: &Path) -> Option<Self> {
        let name = path.file_name();
        match self {
            Self::Collection => Some(Self::Object),
            Self::Dump if METADATA_DIRS.iter().any(|dir| is_named(name, dir)) => {
                Some(Self::Collection)
            }
            Self::Object if is_part_collection(name) => Some(Self::Collection),
            _ => None,
        }
    }
}

impl Index {
    fn covers(&self, path: &Path) -> bool {
        path.ancestors().any(|p| self.links.contains_key(p))
    }

    fn record(
        &mut self,
        entry: &DirEntry,
        level: Level,
        pending: &mut Vec<(PathBuf, Level)>,
    ) -> io::Result<()> {
        let path = entry.path();
        let child = level.child(&path);
        if child.is_none() && matches!(level, Level::Dump) {
            return Ok(());
        }
        if linked(entry)? {
            let target = path.canonicalize()?;
            if let Some(child) = child
                && target.metadata()?.is_dir()
            {
                pending.push((target.clone(), child));
            }
            if target != path {
                self.links.entry(target).or_default().push(path);
            }
        } else if let Some(child) = child
            && entry.file_type()?.is_dir()
        {
            pending.push((path, child));
        }
        Ok(())
    }

    fn collect(
        &self,
        root: &Path,
        files: &[PathBuf],
        unlisted: &[PathBuf],
        found: &mut BTreeSet<PathBuf>,
    ) -> Result<(), PathBuf> {
        for dir in unlisted {
            if self.covers(dir) {
                return Err(dir.clone());
            }
        }
        for file in files {
            let mut names = BTreeSet::new();
            self.expand(file, &mut Vec::new(), &mut names)?;
            found.extend(
                names
                    .into_iter()
                    .filter(|p| p.starts_with(root) && !files.contains(p)),
            );
        }
        Ok(())
    }

    /// Replace each real prefix by its names, then look for names of its parent.
    /// A link to a description file matches the whole path.
    fn expand(
        &self,
        file: &Path,
        branch: &mut Vec<PathBuf>,
        names: &mut BTreeSet<PathBuf>,
    ) -> Result<(), PathBuf> {
        for target in file.ancestors() {
            let Some(links) = self.links.get(target) else {
                continue;
            };
            if branch.iter().any(|dir| dir == target) {
                continue;
            }
            if branch.len() >= LINK_STEPS {
                return Err(target.to_owned());
            }
            branch.push(target.to_owned());
            let rest = file.strip_prefix(target).unwrap_or(Path::new(""));
            for link in links {
                let mut name = link.clone();
                if !rest.as_os_str().is_empty() {
                    name.push(rest);
                }
                if names.insert(name.clone()) {
                    if names.len() > MAX_DIRS {
                        return Err(target.to_owned());
                    }
                    self.expand(&name, branch, names)?;
                }
            }
            branch.pop();
        }
        Ok(())
    }
}

#[cfg(windows)]
fn linked(entry: &DirEntry) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt as _;

    const REPARSE_POINT: u32 = 0x400;
    Ok(entry.metadata()?.file_attributes() & REPARSE_POINT != 0)
}

#[cfg(not(windows))]
fn linked(entry: &DirEntry) -> io::Result<bool> {
    Ok(entry.file_type()?.is_symlink())
}
