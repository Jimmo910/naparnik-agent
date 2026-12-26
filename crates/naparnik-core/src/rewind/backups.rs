//! The earlier contents of changed files: `<session id>.files/<SHA-256>` next to the journal
//! (0700 and 0600 on Unix), removed with it ([`crate::session::remove_journal_files`]).

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use sha2::{Digest as _, Sha256};

use super::{FileChange, FileState, text};
use crate::config::trust::sha256_hex;
use crate::permissions::{PathGuard, PathVerdict, resolve_path};
use crate::session::create_private_dir;

/// Extension of the directory.
pub const BACKUPS_EXT: &str = "files";
/// The largest file kept (as much as `read_file` reads, so what the model can edit).
pub const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
/// The most kept for one session.
pub const MAX_SESSION_BYTES: u64 = 200 * 1024 * 1024;

/// Why a file was not put back.
#[derive(Debug, thiserror::Error)]
pub enum NotRestored {
    #[error("{}", text::REWIND_LINK)]
    Link,
    #[error("{}", text::REWIND_SECRET)]
    Secret,
    #[error("{}", text::REWIND_CHANGED)]
    Changed,
    #[error("{}", text::REWIND_UNVERIFIED)]
    Unverified,
    #[error("{}", text::REWIND_NO_COPY)]
    NoCopy,
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// The kept contents of one session. Blocking file work.
#[derive(Debug)]
pub struct Backups {
    dir: PathBuf,
    max_file: u64,
    max_session: u64,
    /// Bytes in `dir`, counted at the first write.
    used: Mutex<Option<u64>>,
}

impl Backups {
    /// The contents kept for the session of `journal`; creates nothing yet.
    pub fn beside(journal: &Path) -> Self {
        Self::with_limits(journal, MAX_FILE_BYTES, MAX_SESSION_BYTES)
    }

    pub fn with_limits(journal: &Path, max_file: u64, max_session: u64) -> Self {
        Self {
            dir: journal.with_extension(BACKUPS_EXT),
            max_file,
            max_session,
            used: Mutex::new(None),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// What `path` is like now, without keeping it.
    pub fn state(&self, path: &Path) -> FileState {
        let state = self.look(path).0;
        if state == FileState::NotCovered {
            return self.large_file(path).unwrap_or(FileState::NotCovered);
        }
        state
    }

    /// Identify a file too large to back up without loading it into memory. Bound the
    /// read even if another process keeps appending to it.
    fn large_file(&self, path: &Path) -> io::Result<FileState> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() <= self.max_file {
            return Ok(FileState::NotCovered);
        }
        let mut file = File::open(path)?.take(meta.len().saturating_add(1));
        let mut hash = Sha256::new();
        let mut buf = [0; 16384];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if file.limit() != 1 {
            return Ok(FileState::NotCovered);
        }
        let mut sha256 = String::with_capacity(64);
        for byte in hash.finalize() {
            let _ = write!(sha256, "{byte:02x}");
        }
        Ok(FileState::File {
            sha256,
            mode: mode_of(&meta),
        })
    }

    /// What `path` is like now, with its content kept for [`Backups::restore`].
    pub fn keep(&self, path: &Path, guard: &PathGuard) -> FileState {
        if is_secret(path, guard) {
            return FileState::NotCovered;
        }
        let (state, bytes) = self.look(path);
        match &state {
            FileState::File { sha256, .. } if !self.store(sha256, &bytes).unwrap_or(false) => {
                FileState::NotCovered
            }
            _ => state,
        }
    }

    fn look(&self, path: &Path) -> (FileState, Vec<u8>) {
        match self.read(path) {
            Ok(Some((bytes, mode))) => {
                let sha256 = sha256_hex(&bytes);
                (FileState::File { sha256, mode }, bytes)
            }
            Ok(None) => (FileState::NotCovered, Vec::new()),
            Err(e) if e.kind() == ErrorKind::NotFound => (FileState::Absent, Vec::new()),
            Err(_) => (FileState::NotCovered, Vec::new()),
        }
    }

    /// The bytes and the mode; `None`: not a plain file, or too big.
    fn read(&self, path: &Path) -> io::Result<Option<(Vec<u8>, Option<u32>)>> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() > self.max_file {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        let limit = self.max_file.saturating_add(1);
        File::open(path)?.take(limit).read_to_end(&mut bytes)?;
        let fits = bytes.len() as u64 <= self.max_file;
        Ok(fits.then(|| (bytes, mode_of(&meta))))
    }

    /// `false`: there is no room.
    fn store(&self, sha256: &str, bytes: &[u8]) -> io::Result<bool> {
        let blob = self.dir.join(sha256);
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        if blob.is_file() {
            return Ok(true);
        }
        let before = used.unwrap_or_else(|| size_of_files(&self.dir));
        let after = before.saturating_add(bytes.len() as u64);
        if after > self.max_session {
            *used = Some(before);
            return Ok(false);
        }
        create_private_dir(&self.dir)?;
        // A temporary file is 0600 on Unix.
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(bytes)?;
        tmp.persist(&blob).map_err(|e| e.error)?;
        *used = Some(after);
        Ok(true)
    }

    /// Puts the file back; nothing is changed on an error.
    pub fn restore(&self, change: &FileChange, guard: &PathGuard) -> Result<(), NotRestored> {
        let path = change.path.as_path();
        if is_secret(path, guard) {
            return Err(NotRestored::Secret);
        }
        // The recorded path had its links resolved: one that resolves to something else now goes
        // through a link that was not there.
        let link = fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink());
        if link || resolve_path(path, Path::new("")) != path {
            return Err(NotRestored::Link);
        }
        if change.now == FileState::NotCovered {
            return Err(NotRestored::Unverified);
        }
        let now = self.state(path);
        if now == FileState::NotCovered {
            return Err(NotRestored::Unverified);
        }
        if now != change.now {
            return Err(NotRestored::Changed);
        }
        match &change.then {
            FileState::Absent => fs::remove_file(path)?,
            FileState::File { sha256, mode } => {
                let bytes = fs::read(self.dir.join(sha256)).map_err(|_| NotRestored::NoCopy)?;
                if sha256_hex(&bytes) != *sha256 {
                    return Err(NotRestored::NoCopy);
                }
                write(path, &bytes, *mode)?;
            }
            FileState::NotCovered => return Err(NotRestored::NoCopy),
        }
        Ok(())
    }
}

fn is_secret(path: &Path, guard: &PathGuard) -> bool {
    guard.check(path, Path::new(""), true) == PathVerdict::Secret
}

fn size_of_files(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let sizes = entries.flatten().filter_map(|e| e.metadata().ok());
    sizes.map(|m| m.len()).sum()
}

/// Through a temporary file in the same directory and a rename, which never follows a link.
/// Without a recorded `mode` a plain file that is there keeps its own; otherwise the result gets
/// the mode of any new file (a link or a special file lends none).
pub(super) fn write(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mode = mode.or_else(|| {
        let file = fs::symlink_metadata(path)
            .ok()
            .filter(fs::Metadata::is_file);
        file.and_then(|meta| mode_of(&meta))
    });
    let mut builder = tempfile::Builder::new();
    builder.prefix(".naparnik-").suffix(".tmp");
    let mut tmp = if mode.is_none() {
        temporary_for_a_new_file(&builder, dir)?
    } else {
        builder.tempfile_in(dir)?
    };
    tmp.write_all(bytes)?;
    if let Some(mode) = mode {
        set_mode(tmp.as_file(), mode)?;
    }
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(unix)]
fn mode_of(meta: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(meta.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn mode_of(_meta: &fs::Metadata) -> Option<u32> {
    None
}

#[cfg(unix)]
fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_file: &File, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Opened the way any program creates a file: the system takes the process umask away from the
/// mode `OpenOptions` asks for.
#[cfg(unix)]
fn temporary_for_a_new_file(
    builder: &tempfile::Builder<'_, '_>,
    dir: &Path,
) -> io::Result<tempfile::NamedTempFile> {
    builder.make_in(dir, |path| {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    })
}

#[cfg(not(unix))]
fn temporary_for_a_new_file(
    builder: &tempfile::Builder<'_, '_>,
    dir: &Path,
) -> io::Result<tempfile::NamedTempFile> {
    builder.tempfile_in(dir)
}
