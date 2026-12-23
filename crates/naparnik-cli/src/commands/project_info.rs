//! A fast, marker-only check of the current directory.

use std::io;
use std::path::Path;

use crate::text;

pub(super) fn run() -> anyhow::Result<u8> {
    let dir = std::env::current_dir()?;
    let dump = regular_marker(&dir, &["Configuration.xml"])?;
    let edt = regular_marker(&dir, &[".project"])?
        && regular_marker(&dir, &["src", "Configuration", "Configuration.mdo"])?;
    let message = match (dump, edt) {
        (true, false) => text::PROJECT_INFO_DUMP,
        (false, true) => text::PROJECT_INFO_EDT,
        (true, true) => text::PROJECT_INFO_MIXED,
        (false, false) => text::PROJECT_INFO_NONE,
    };
    println!("{message}");
    Ok(0)
}

/// Inspect each path component without opening the file or following a symlink.
fn regular_marker(root: &Path, components: &[&str]) -> io::Result<bool> {
    let Some((file, directories)) = components.split_last() else {
        return Ok(false);
    };
    let mut path = root.to_path_buf();
    for directory in directories {
        path.push(directory);
        if !file_type(&path)?.is_some_and(|kind| kind.is_dir()) {
            return Ok(false);
        }
    }
    path.push(file);
    Ok(file_type(&path)?.is_some_and(|kind| kind.is_file()))
}

fn file_type(path: &Path) -> io::Result<Option<std::fs::FileType>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
