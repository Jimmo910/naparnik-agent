//! Read-only checks and diagnostics for session retention.

use std::io;
use std::path::Path;

use super::reader::{JournalError, checked_journal_files, summarize};
use crate::text;

/// Read-only diagnostic for retention. Bound the reads of each journal as in the session list.
pub fn check_journals(data_dir: &Path) -> io::Result<()> {
    for file in checked_journal_files(data_dir)? {
        match summarize(&file.path) {
            Ok(_) => {}
            Err(JournalError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(check_error(error)),
        }
    }
    Ok(())
}

/// A parser's message may quote private data from a different session.
pub(super) fn check_error(error: JournalError) -> io::Error {
    match error {
        JournalError::BadHeader { path, .. } => {
            io::Error::other(format!("{} {}", text::JOURNAL_BAD_HEADER, path.display()))
        }
        other => io::Error::other(other),
    }
}

pub(super) fn at_path(path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}
