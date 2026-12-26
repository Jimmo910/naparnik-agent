//! The marks of the archive: empty files next to a journal. The journal itself is not touched, so
//! its format and its last write stay, and a program that does not know the marks ignores them.
//! `<id>.archived` is an archived session: it is in no list but that of the archive, and
//! `sessions.keep_days` does not remove it ([`super::expired_sessions`]). `<id>.restored` is one
//! brought back: its time starts a new term of `sessions.keep_days`.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::reader::{JournalSummary, list_journal_files, summarize};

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
fn keeps(journal: &Path, since: SystemTime) -> bool {
    if archive_path(journal).try_exists().unwrap_or(true) {
        return true;
    }
    match fs::metadata(restored_path(journal)) {
        Ok(mark) => mark.modified().map_or(true, |at| at >= since),
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

fn cutoff(keep_days: u32, now: SystemTime) -> Option<SystemTime> {
    if keep_days == 0 {
        return None;
    }
    now.checked_sub(Duration::from_secs(u64::from(keep_days) * 86_400))
}

/// Recheck after taking the session lock. A missing or unreadable journal stays out of cleanup.
pub fn still_expired(journal: &Path, keep_days: u32, now: SystemTime) -> bool {
    let Some(since) = cutoff(keep_days, now) else {
        return false;
    };
    let Ok(meta) = fs::symlink_metadata(journal) else {
        return false;
    };
    meta.is_file() && meta.modified().is_ok_and(|at| at < since) && !keeps(journal, since)
}

/// All readable journals under `<data_dir>/sessions/<YYYY>/<MM>/` ([`summarize`]: bounded reads),
/// the most recently active first (ties: the newer session id first). Unreadable journals and the
/// archived sessions are left out.
pub fn list_sessions(data_dir: &Path) -> Vec<JournalSummary> {
    summaries(data_dir, false)
}

/// The archived sessions only, in the order of [`list_sessions`].
pub fn list_archived_sessions(data_dir: &Path) -> Vec<JournalSummary> {
    summaries(data_dir, true)
}

fn summaries(data_dir: &Path, archived: bool) -> Vec<JournalSummary> {
    list_journal_files(data_dir)
        .into_iter()
        .filter(|f| is_archived(&f.path) == archived)
        .filter_map(|f| summarize(&f.path).ok())
        .collect()
}

/// Sessions whose journal was last written more than `keep_days` days before `now`, without the
/// archived ones and those brought back from the archive since then; `keep_days == 0` keeps
/// everything.
pub fn expired_sessions(data_dir: &Path, keep_days: u32, now: SystemTime) -> Vec<JournalSummary> {
    let Some(cutoff) = cutoff(keep_days, now) else {
        return Vec::new();
    };
    // Selected by modification time first: only the expired journals are opened.
    list_journal_files(data_dir)
        .into_iter()
        .filter(|f| f.modified < cutoff && !keeps(&f.path, cutoff))
        .filter_map(|f| summarize(&f.path).ok())
        .collect()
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
