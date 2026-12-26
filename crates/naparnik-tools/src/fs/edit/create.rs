//! Publish a new file without replacing an entry that appeared since planning.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::Path;

use tempfile::NamedTempFile;

/// `false` asks the model to read the file again.
pub(super) fn persist(tmp: NamedTempFile, target: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    match tmp.persist_noclobber(target) {
        Ok(_) => Ok(true),
        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) if e.error.kind() == ErrorKind::NotFound => Err(e.error),
        Err(e) => {
            drop(e.file);
            create_new(target, bytes)
        }
    }
}

/// No exclusive rename or hard links. An ordinary rename over a reservation could
/// replace someone else's file. Write through the exclusive handle, never unlink by
/// name on failure. An interrupted write here can leave a partial new file.
fn create_new(target: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    let mut options = fs::File::options();
    options.create_new(true).append(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    match options.open(target) {
        Ok(mut file) => fill_new(&mut file, target, bytes),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

fn fill_new(file: &mut fs::File, target: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    if !our_new_file(file, target, 0)? {
        return Ok(false);
    }
    file.write_all(bytes)?;
    our_new_file(file, target, bytes.len() as u64)
}

fn our_new_file(file: &fs::File, _target: &Path, len: u64) -> std::io::Result<bool> {
    let opened = file.metadata()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let same = _target
            .symlink_metadata()
            .is_ok_and(|at| at.is_file() && at.dev() == opened.dev() && at.ino() == opened.ino());
        if !same {
            return Ok(false);
        }
    }
    Ok(opened.len() == len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_creation_fallback_only_writes_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        assert!(create_new(&path, b"mine").unwrap());
        assert!(!create_new(&path, b"other").unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        let empty = dir.path().join("empty");
        fs::File::create_new(&empty).unwrap();
        assert!(!create_new(&empty, b"other").unwrap());
        assert_eq!(empty.metadata().unwrap().len(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn the_fallback_never_replaces_or_removes_a_changed_reservation() {
        let dir = tempfile::tempdir().unwrap();
        for replaced in [false, true] {
            let path = dir.path().join(format!("new-{replaced}"));
            let mut file = fs::File::options()
                .create_new(true)
                .append(true)
                .open(&path)
                .unwrap();
            if replaced {
                fs::rename(&path, dir.path().join("moved")).unwrap();
            }
            fs::write(&path, "mine").unwrap();
            assert!(!fill_new(&mut file, &path, b"other").unwrap());
            assert_eq!(fs::read(&path).unwrap(), b"mine");
            if replaced {
                assert_eq!(file.metadata().unwrap().len(), 0);
            }
        }
    }
}
