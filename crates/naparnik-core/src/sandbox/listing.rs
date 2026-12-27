//! Directory listings shared by the sandbox walks.

use std::fs::{self, DirEntry, FileType};
use std::io::ErrorKind;
use std::path::Path;

use super::SandboxError;

type Entry = Result<(DirEntry, FileType), SandboxError>;

pub(super) fn entries(dir: &Path) -> Result<impl Iterator<Item = Entry>, SandboxError> {
    let failed = move |_| SandboxError::ScanDirectory(dir.to_path_buf());
    let listing = match fs::read_dir(dir) {
        Ok(listing) => Some(listing),
        // A configured path can be a single file or absent.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => None,
        Err(e) => return Err(failed(e)),
    };
    Ok(listing.into_iter().flatten().map(move |entry| {
        let entry = entry.map_err(failed)?;
        let kind = entry.file_type().map_err(failed)?;
        Ok((entry, kind))
    }))
}
