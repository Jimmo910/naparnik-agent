//! Secret names in a directory of `PATH`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::permissions::is_secret_name;

/// How many entries of one directory of `PATH` in the home are looked at, at most: the search is
/// made before every command.
pub(super) const MAX_ENTRIES: usize = 20_000;

/// The files and directories with a secret name in `dir`, also below its subdirectories when
/// `is_deep`; `None` past `limit` then. A link is left out: its target may be the certificates of
/// the system, and a target elsewhere is not shown with it.
pub(super) fn in_dir(dir: &Path, is_deep: bool, limit: usize) -> Option<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        let entries: Vec<fs::DirEntry> = entries.collect();
        seen += entries.len();
        if is_deep && seen > limit {
            return None;
        }
        for entry in entries
            .iter()
            .filter(|entry| !is_kind(entry, fs::FileType::is_symlink))
        {
            if is_secret_name(&entry.file_name().to_string_lossy()) {
                found.push(entry.path());
            } else if is_deep && is_kind(entry, fs::FileType::is_dir) {
                stack.push(entry.path());
            }
        }
    }
    Some(found)
}

fn is_kind(entry: &fs::DirEntry, is: fn(&fs::FileType) -> bool) -> bool {
    entry.file_type().is_ok_and(|kind| is(&kind))
}
