//! Directory listings shared by the sandbox walks.

use std::fs::{self, DirEntry, FileType};
use std::io::ErrorKind;
use std::path::Path;

use super::SandboxError;

type Entry = Result<(DirEntry, FileType), SandboxError>;

/// Returns ownership and search permission for the effective user, if known.
#[derive(Debug, Clone, Copy, Eq)]
pub struct DirectoryProbe(pub fn(&Path, &std::io::Error) -> Option<(bool, bool)>);

impl PartialEq for DirectoryProbe {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

fn may_skip(owned: bool, searchable: bool) -> bool {
    !owned && !searchable
}

#[test]
fn listing_permission_depends_on_ownership_and_search_access() {
    assert!(may_skip(false, false));
    assert!(!may_skip(true, false));
    assert!(!may_skip(false, true));
    assert!(!may_skip(true, true));
}

pub(super) fn entries(
    dir: &Path,
    probe: Option<DirectoryProbe>,
) -> Result<impl Iterator<Item = Entry>, SandboxError> {
    let failed = move |_| SandboxError::ScanDirectory(dir.to_path_buf());
    let listing = match fs::read_dir(dir) {
        Ok(listing) => Some(listing),
        // A configured path can be a single file or absent.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => None,
        Err(e)
            if e.kind() == ErrorKind::PermissionDenied
                && probe
                    .and_then(|probe| (probe.0)(dir, &e))
                    .is_some_and(|(owned, searchable)| may_skip(owned, searchable)) =>
        {
            None
        }
        Err(e) => return Err(failed(e)),
    };
    Ok(listing.into_iter().flatten().map(move |entry| {
        let entry = entry.map_err(failed)?;
        let kind = entry.file_type().map_err(failed)?;
        Ok((entry, kind))
    }))
}
