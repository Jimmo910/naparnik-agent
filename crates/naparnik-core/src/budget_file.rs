//! The same reading for the JSON command and the last successful measurement on disk.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use naparnik_api::{Budget, BudgetLimit};
use serde::Serialize;

use crate::config::Dirs;
use crate::session::create_private_dir;

#[derive(Serialize)]
struct Reading<'a> {
    version: u8,
    account: &'a str,
    fetched_at: String,
    limits: Limits<'a>,
}

#[derive(Serialize)]
struct Limits<'a> {
    sliding_5h: Option<Limit<'a>>,
    weekly: Option<Limit<'a>>,
}

#[derive(Serialize)]
struct Limit<'a> {
    used_percent: f64,
    resets_at: Option<&'a str>,
}

fn limit(value: &BudgetLimit) -> Limit<'_> {
    Limit {
        used_percent: value.used_percent,
        resets_at: value.resets_at.as_deref().filter(|at| rfc3339(at)),
    }
}

/// A timestamp parser also accepts compact dates and zone annotations. Keep only RFC 3339
/// and preserve the service's original offset and fractional seconds.
fn rfc3339(at: &str) -> bool {
    let Some((date, time)) = at.split_once(['T', 't']) else {
        return false;
    };
    let Some((clock, offset)) = time.split_once(['+', '-', 'Z', 'z']) else {
        return false;
    };
    let seconds = clock.split_once('.').map_or(clock, |(time, _)| time);
    date.len() == 10
        && seconds.len() == 8
        && (offset.is_empty() || (offset.len() == 5 && offset.as_bytes()[2] == b':'))
        && at.parse::<Timestamp>().is_ok()
}

/// Shared by the session's client and all its clones, including agents.
pub struct BudgetFile {
    path: PathBuf,
    account: String,
    last: Arc<Mutex<Option<Timestamp>>>,
}

impl BudgetFile {
    pub fn new(dirs: &Dirs, account: &str) -> Self {
        Self {
            path: dirs.budget_file(),
            account: account.to_owned(),
            last: Arc::default(),
        }
    }

    /// Returns the complete JSON line. Disk work runs off the request path, within the
    /// runtime's existing grace period on exit. A failed write leaves the old file alone.
    pub fn record(&self, budget: &Budget) -> serde_json::Result<Arc<[u8]>> {
        let now = Timestamp::now();
        let mut bytes = serde_json::to_vec(&Reading {
            version: 1,
            account: &self.account,
            fetched_at: now.to_string(),
            limits: Limits {
                sliding_5h: budget.limits.sliding_5h.as_ref().map(limit),
                weekly: budget.limits.weekly.as_ref().map(limit),
            },
        })?;
        bytes.push(b'\n');
        let line: Arc<[u8]> = bytes.into();
        let contents = Arc::clone(&line);
        let last = Arc::clone(&self.last);
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            // Workers can start out of order. Only workers wait on this lock.
            if let Ok(mut previous) = last.lock()
                && previous.is_none_or(|time| time <= now)
                && replace(&path, &contents).is_ok()
            {
                *previous = Some(now);
            }
        });
        Ok(line)
    }
}

fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    create_private_dir(dir)?;
    // NamedTempFile creates the file with mode 0600 on Unix. Windows inherits the data
    // directory's permissions, just as for journals. Drop cleans up after any error.
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(contents)?;
    staged.persist(path).map_err(|e| e.error)?;
    Ok(())
}
