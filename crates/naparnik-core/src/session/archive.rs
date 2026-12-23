//! The marks of the archive: empty files next to a journal. The journal itself is not touched, so
//! its format and its last write stay, and a program that does not know the marks ignores them.
//! `<id>.archived` is an archived session: it is in no list but that of the archive, and
//! `sessions.keep_days` does not remove it ([`super::expired_sessions`]). `<id>.restored` is one
//! brought back: its time starts a new term of `sessions.keep_days`.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Extension of the archive marks (`<id>.archived`).
pub const ARCHIVE_EXT: &str = "archived";

/// Extension of the marks of sessions brought back (`<id>.restored`).
pub const RESTORED_EXT: &str = "restored";

/// The mark of the session of `journal`.
pub fn archive_path(journal: &Path) -> PathBuf {
    journal.with_extension(ARCHIVE_EXT)
}

/// The session of `journal` is in the archive.
pub fn is_archived(journal: &Path) -> bool {
    archive_path(journal).exists()
}

/// Puts the session of `journal` into the archive.
pub fn archive(journal: &Path) -> io::Result<()> {
    fs::write(archive_path(journal), [])
}

/// The mark of a session of `journal` that was brought back.
pub fn restored_path(journal: &Path) -> PathBuf {
    journal.with_extension(RESTORED_EXT)
}

/// The archive keeps the session of `journal` from `sessions.keep_days`: it is there, or it was
/// brought back at `since` or later.
pub(super) fn keeps(journal: &Path, since: SystemTime) -> bool {
    let restored = fs::metadata(restored_path(journal)).and_then(|mark| mark.modified());
    is_archived(journal) || restored.is_ok_and(|at| at >= since)
}

/// Removes the marks of a journal that is gone.
pub(super) fn remove_marks(journal: &Path) {
    let _ = fs::remove_file(archive_path(journal));
    let _ = fs::remove_file(restored_path(journal));
}

/// Brings the session of `journal` back; nothing for one that is not archived. Its term of
/// `sessions.keep_days` starts again at `now`, otherwise it would be removed at once. The journal
/// keeps its time: it says when the session was last active, and `--continue` goes by it.
pub fn unarchive(journal: &Path, now: SystemTime) -> io::Result<()> {
    if !is_archived(journal) {
        return Ok(());
    }
    File::options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(restored_path(journal))?
        .set_modified(now)?;
    fs::remove_file(archive_path(journal))
}
