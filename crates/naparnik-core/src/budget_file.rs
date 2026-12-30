//! The same reading for the JSON command and the last successful measurement on disk.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use naparnik_api::{Budget, BudgetLimit};
use serde::Serialize;
use tokio::sync::watch;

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

/// All clients writing the same budget file during one run, including agents.
#[derive(Debug, Default)]
pub struct BudgetWrites {
    issued: AtomicU64,
    saved: Mutex<u64>,
    pending: watch::Sender<usize>,
}

impl BudgetWrites {
    /// Wait before runtime shutdown, which can cancel queued blocking tasks.
    pub async fn wait(&self) {
        let mut pending = self.pending.subscribe();
        let _ = pending.wait_for(|count| *count == 0).await;
    }
}

struct Pending {
    writes: Arc<BudgetWrites>,
    order: u64,
    path: PathBuf,
    line: Arc<[u8]>,
}

impl Pending {
    fn save(self) {
        // Only the workers wait for disk I/O. They can start in any order.
        if let Ok(mut saved) = self.writes.saved.lock()
            && *saved < self.order
            && replace(&self.path, &self.line).is_ok()
        {
            *saved = self.order;
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.writes.pending.send_modify(|count| *count -= 1);
    }
}

/// The output path and account label of one client.
pub struct BudgetFile {
    path: PathBuf,
    account: String,
    writes: Arc<BudgetWrites>,
}

impl BudgetFile {
    pub fn new(dirs: &Dirs, account: &str) -> Self {
        Self::with_writes(dirs, account, Arc::default())
    }

    pub fn with_writes(dirs: &Dirs, account: &str, writes: Arc<BudgetWrites>) -> Self {
        Self {
            path: dirs.budget_file(),
            account: account.to_owned(),
            writes,
        }
    }

    /// Returns the complete JSON line. A failed write leaves the old file alone.
    pub fn record(&self, budget: &Budget) -> serde_json::Result<Arc<[u8]>> {
        let write = self.prepare(budget, Timestamp::now)?;
        let line = Arc::clone(&write.line);
        tokio::task::spawn_blocking(move || write.save());
        Ok(line)
    }

    fn prepare(
        &self,
        budget: &Budget,
        clock: impl FnOnce() -> Timestamp,
    ) -> serde_json::Result<Pending> {
        // Wall time can repeat or move backwards. Order readings before serialization.
        let order = self.writes.issued.fetch_add(1, Ordering::Relaxed) + 1;
        let mut bytes = serde_json::to_vec(&Reading {
            version: 1,
            account: &self.account,
            fetched_at: clock().to_string(),
            limits: Limits {
                sliding_5h: budget.limits.sliding_5h.as_ref().map(limit),
                weekly: budget.limits.weekly.as_ref().map(limit),
            },
        })?;
        bytes.push(b'\n');
        self.writes.pending.send_modify(|count| *count += 1);
        Ok(Pending {
            writes: Arc::clone(&self.writes),
            order,
            path: self.path.clone(),
            line: bytes.into(),
        })
    }
}

fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    create_private_dir(dir)?;
    // NamedTempFile creates the file with mode 0600 on Unix. Windows inherits the data
    // directory's permissions, just as for journals. Drop cleans up after any error.
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(contents)?;
    #[cfg(not(windows))]
    {
        staged.persist(path).map(drop).map_err(|e| e.error)
    }
    #[cfg(windows)]
    {
        persist(staged, path, || {
            std::thread::sleep(std::time::Duration::from_millis(10));
        })
    }
}

/// A reader can briefly prevent replacement on Windows. Keep the same staged file
/// for each attempt and never remove the destination.
#[cfg(windows)]
fn persist(
    mut staged: tempfile::NamedTempFile,
    path: &Path,
    mut pause: impl FnMut(),
) -> io::Result<()> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let busy = |error: &io::Error| {
        matches!(
            error.raw_os_error(),
            Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION)
        )
    };
    for _ in 0..5 {
        match staged.persist(path) {
            Ok(_) => return Ok(()),
            Err(e) if busy(&e.error) => {
                staged = e.file;
                pause();
            }
            Err(e) => return Err(e.error),
        }
    }
    staged.persist(path).map(drop).map_err(|e| e.error)
}

#[cfg(test)]
mod tests;
