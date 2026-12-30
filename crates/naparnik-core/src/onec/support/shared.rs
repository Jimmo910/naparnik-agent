//! Logical names of edited files in collections that share directories.

use std::collections::{BTreeSet, HashSet};
use std::fs::DirEntry;
use std::path::{Path, PathBuf};

use super::places::{METADATA_DIRS, is_named, is_part_collection};
use super::{LINK_STEPS, Support, SupportLock, occupied};

impl SupportLock {
    pub(super) fn shared_objects(
        &self,
        inputs: &BTreeSet<PathBuf>,
        files: &[PathBuf],
    ) -> BTreeSet<PathBuf> {
        let mut roots = BTreeSet::new();
        for input in inputs {
            let Some(root) = input.parent().and_then(Path::parent) else {
                continue;
            };
            if !roots.contains(root) && occupied(input) && *self.support(input) != Support::Absent {
                roots.insert(root);
            }
        }
        let mut names = Names {
            files,
            found: BTreeSet::new(),
            branch: HashSet::new(),
        };
        for root in roots {
            names.visit(root, Level::Dump);
        }
        names.found
    }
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

struct Names<'a> {
    files: &'a [PathBuf],
    found: BTreeSet<PathBuf>,
    branch: HashSet<PathBuf>,
}

impl Names<'_> {
    /// Keep the spelling of every collection and object, including nested forms and commands.
    fn visit(&mut self, dir: &Path, level: Level) {
        let mut pending = vec![(dir.to_owned(), level)];
        while let Some((dir, level)) = pending.pop() {
            let Ok(entries) = dir.read_dir() else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(child) = level.child(&path) else {
                    continue;
                };
                if linked(&entry) {
                    self.visit_link(&path, child);
                } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    pending.push((path, child));
                }
            }
        }
    }

    fn visit_link(&mut self, link: &Path, level: Level) {
        let Ok(target) = link.canonicalize() else {
            return;
        };
        for file in self.files {
            if let Ok(rest) = file.strip_prefix(&target)
                && !rest.as_os_str().is_empty()
            {
                let name = link.join(rest);
                if !self.files.contains(&name) {
                    self.found.insert(name);
                }
            }
        }
        // The same destination can belong to several objects on different branches.
        if self.branch.len() < LINK_STEPS && self.branch.insert(target.clone()) {
            self.visit(link, level);
            self.branch.remove(&target);
        }
    }
}

#[cfg(windows)]
fn linked(entry: &DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const REPARSE_POINT: u32 = 0x400;
    entry
        .metadata()
        .is_ok_and(|meta| meta.file_attributes() & REPARSE_POINT != 0)
}

#[cfg(not(windows))]
fn linked(entry: &DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_symlink())
}
