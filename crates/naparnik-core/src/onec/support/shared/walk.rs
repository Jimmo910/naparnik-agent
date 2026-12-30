//! Build a reverse index of links, listing each physical directory once.

use std::collections::HashSet;
use std::fs::DirEntry;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use super::{Index, METADATA_DIRS, SupportLock, is_named};
use crate::onec::CONFIGURATION_XML;
use crate::onec::support::inputs::future_source;
use crate::onec::support::places::{EXT, is_part_collection};

const MAX_DIRS: usize = 300_000;

impl SupportLock {
    pub(in crate::onec::support) fn directory_limit(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.memory().directory_limit {
            return limit;
        }
        MAX_DIRS
    }

    pub(super) fn directory_map(
        &self,
        root: &Path,
        canonical: &impl Fn(&Path) -> io::Result<PathBuf>,
        final_names: bool,
    ) -> Result<Index, PathBuf> {
        let mut index = Index::default();
        let mut pending = vec![(root.to_owned(), Level::Dump)];
        let mut visited = HashSet::new();
        let limit = self.directory_limit();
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
                    .record(&entry, level, &mut pending, canonical, final_names)
                    .map_err(|_| dir.clone())?;
            }
        }
        Ok(index)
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

fn configuration_entry(path: &Path) -> bool {
    [EXT, "Configuration", CONFIGURATION_XML]
        .iter()
        .any(|name| is_named(path.file_name(), name))
}

impl Index {
    fn record(
        &mut self,
        entry: &DirEntry,
        level: Level,
        pending: &mut Vec<(PathBuf, Level)>,
        canonical: &impl Fn(&Path) -> io::Result<PathBuf>,
        final_names: bool,
    ) -> io::Result<()> {
        let path = entry.path();
        let child = level.child(&path);
        if matches!(level, Level::Dump) && child.is_none() && !configuration_entry(&path) {
            return Ok(());
        }
        if linked(entry)? {
            let target = destination(&path, canonical, final_names)?;
            if let Some(child) = child
                && directory(&target)?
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
}

/// Retain the destination even when the file will be created by the edit.
fn destination(
    path: &Path,
    canonical: &impl Fn(&Path) -> io::Result<PathBuf>,
    final_names: bool,
) -> io::Result<PathBuf> {
    match canonical(path) {
        Err(error)
            if (!final_names && path.metadata().is_ok())
                || matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Unsupported) =>
        {
            path.parent()
                .and_then(|dir| future_source(path, dir))
                .ok_or(error)
        }
        result => result,
    }
}

fn directory(target: &Path) -> io::Result<bool> {
    match target.metadata() {
        Ok(meta) => Ok(meta.is_dir()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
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
