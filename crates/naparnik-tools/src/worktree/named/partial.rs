//! An interrupted checkout has no usable index. List before the Git checks,
//! then remove only listed files and empty directories, never a whole tree.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use cap_std::fs::{Dir, Metadata};

use super::{Error, Result};

#[derive(Default)]
pub(super) struct Files {
    files: Vec<(PathBuf, Metadata)>,
    directories: Vec<PathBuf>,
    registration: Option<Metadata>,
}

impl Files {
    pub(super) async fn list(root: &Path) -> Result<Self> {
        let path = root.to_owned();
        tokio::task::spawn_blocking(move || Self::snapshot(&path))
            .await
            .map_err(io::Error::other)?
            .map_err(|_| Error::Unfinished(root.to_owned()))
    }

    fn snapshot(root: &Path) -> io::Result<Self> {
        let mut list = Self::default();
        let Some(dir) = open(root)? else {
            return Ok(list);
        };
        let mut pending = vec![PathBuf::from(".")];
        while let Some(parent) = pending.pop() {
            for entry in dir.read_dir(&parent)? {
                let path = parent.join(entry?.file_name());
                let meta = dir.symlink_metadata(&path)?;
                if path == Path::new("./.git") {
                    if !meta.is_file() || meta.len() > 256 * 1024 {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    list.registration = Some(meta);
                } else if meta.is_dir() {
                    pending.push(path.clone());
                    list.directories.push(path);
                } else {
                    list.files.push((path, meta));
                }
            }
        }
        Ok(list)
    }

    pub(super) async fn remove(self, root: &Path) -> Result<()> {
        let path = root.to_owned();
        tokio::task::spawn_blocking(move || self.remove_listed(&path))
            .await
            .map_err(io::Error::other)?
            .map_err(|_| Error::Unfinished(root.to_owned()))
    }

    fn remove_listed(self, root: &Path) -> io::Result<()> {
        let Some(dir) = open(root)? else {
            return Ok(());
        };
        for (path, expected) in self.files {
            remove_file(&dir, &path, &expected)?;
        }
        for path in self.directories.into_iter().rev() {
            dir.remove_dir(path)?;
        }
        let pointer = if let Some(meta) = self.registration {
            let data = dir.read(".git")?;
            remove_file(&dir, Path::new(".git"), &meta)?;
            Some(data)
        } else {
            None
        };
        drop(dir);
        if let Err(error) = fs::remove_dir(root) {
            // A late file keeps the copy registered for the next start.
            if let Some(data) = pointer {
                fs::File::create_new(root.join(".git"))?.write_all(&data)?;
            }
            return Err(error);
        }
        Ok(())
    }
}

fn open(root: &Path) -> io::Result<Option<Dir>> {
    match root.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {
            Dir::open_ambient_dir(root, cap_std::ambient_authority()).map(Some)
        }
        Ok(_) => Err(io::ErrorKind::InvalidInput.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn remove_file(dir: &Dir, path: &Path, expected: &Metadata) -> io::Result<()> {
    let now = dir.symlink_metadata(path)?;
    if now.file_type() != expected.file_type()
        || now.len() != expected.len()
        || now.modified()? != expected.modified()?
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    dir.remove_file(path)
}
