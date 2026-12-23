//! Following links without letting a command choose where they lead.

use std::fs;
use std::path::{Path, PathBuf};

use super::inside;

/// As many links on one way as the kernel follows.
const MAX_LINKS: usize = 40;

/// The real path of the absolute `path`; `None` when it does not exist, or when a link on the way
/// lies in one of `roots` (canonical): a command may write there, so the link may be its work, and
/// the next command would see the place it chose. The answer is made of what was looked at here, so
/// a link put in the way meanwhile changes nothing.
pub(super) fn real_path(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut real = PathBuf::new();
    let mut left = parts(path);
    let mut links = 0;
    while let Some(part) = left.pop() {
        if part == Path::new("..") {
            real.pop();
            continue;
        }
        let next = real.join(&part);
        // The root of the file system (Windows: also the prefix before it) is no link.
        if next.parent().is_none() || !next.symlink_metadata().ok()?.is_symlink() {
            real = next;
            continue;
        }
        if links == MAX_LINKS || inside(&real, roots) {
            return None;
        }
        links += 1;
        left.extend(parts(&fs::read_link(&next).ok()?));
    }
    Some(real)
}

/// The components of `path`, the last one first, without `.`.
fn parts(path: &Path) -> Vec<PathBuf> {
    let parts = path.iter().filter(|part| *part != ".");
    parts.rev().map(PathBuf::from).collect()
}
