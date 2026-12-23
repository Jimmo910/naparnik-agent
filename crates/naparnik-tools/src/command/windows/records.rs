//! Which directories have entries of ours: one file per write root in `<data dir>/sandbox-roots`,
//! named by the root's SID, and one with [`KEPT`] after it per directory that only keeps its
//! contents ([`Rule::Contents`]). The same directory can be both. Its first line is the
//! path; the second appears when the entries have been passed on to everything below (a session
//! killed halfway leaves it out, and the next one sets them again). Beside a record there is its lock
//! ([`Records::claim`]): several agents, or several programs, wait for one that is setting the
//! entries, and `sandbox clean` does not run beside it. Commands that find everything there share it
//! ([`Records::share`]). A lock file stays when its record goes: two could
//! hold "the" lock if it were made again. A command may open it for reading like every file of the user, and
//! hold it so: the waiting has an end.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::sandbox::windows::{is_ours, root_sid};
use naparnik_winsandbox::Rule;

const DIR: &str = "sandbox-roots";
const DONE: &str = "done";
const KEPT: &str = "-kept";
/// In front of the name of a record: its lock. Such a name is no record ([`Records::all`]).
const LOCK: &str = "lock-";
/// How long a command waits for another that sets the entries of the same directory.
pub(super) const WAIT: Duration = Duration::from_secs(60);
/// Between two tries.
const PAUSE: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub(super) struct Records(PathBuf);

impl Records {
    pub(super) fn of(data_dir: &Path) -> Self {
        Self(data_dir.join(DIR))
    }

    fn name(root: &Path, rule: Rule) -> String {
        let kind = if rule == Rule::Contents { KEPT } else { "" };
        format!("{}{kind}", root_sid(root))
    }

    fn file(&self, root: &Path, rule: Rule) -> PathBuf {
        self.0.join(Self::name(root, rule))
    }

    fn lock_file(&self, root: &Path, rule: Rule) -> PathBuf {
        self.0.join(format!("{LOCK}{}", Self::name(root, rule)))
    }

    /// The right to set the entries of `root`, and a record that it began; `None`: they are all set.
    /// While another holds it, waits up to `wait` ([`Self::lock`]). The holder calls [`Self::done`] and drops the file; one that
    /// ended before that leaves the work to the next.
    pub(super) fn claim(
        &self,
        root: &Path,
        rule: Rule,
        wait: Duration,
    ) -> io::Result<Option<File>> {
        if self.is_done(root, rule) {
            return Ok(None);
        }
        let lock = self.lock(root, rule, wait)?;
        if self.is_done(root, rule) {
            return Ok(None);
        }
        self.begin(root, rule)?;
        Ok(Some(lock))
    }

    /// The lock of `root` for one alone, held until the file is dropped; [`io::ErrorKind::TimedOut`]:
    /// another still had it, or a share of it, after `wait`.
    pub(super) fn lock(&self, root: &Path, rule: Rule, wait: Duration) -> io::Result<File> {
        self.take(root, rule, wait, File::try_lock)
    }

    /// The lock of `root` shared with others who change nothing there; otherwise like [`Self::lock`].
    pub(super) fn share(&self, root: &Path, rule: Rule, wait: Duration) -> io::Result<File> {
        self.take(root, rule, wait, File::try_lock_shared)
    }

    fn take(
        &self,
        root: &Path,
        rule: Rule,
        wait: Duration,
        try_it: fn(&File) -> Result<(), TryLockError>,
    ) -> io::Result<File> {
        fs::create_dir_all(&self.0)?;
        let mut options = File::options();
        options.write(true).create(true).truncate(false);
        let lock = options.open(self.lock_file(root, rule))?;
        let mut left = wait;
        loop {
            match try_it(&lock) {
                Ok(()) => return Ok(lock),
                Err(TryLockError::Error(e)) => return Err(e),
                Err(TryLockError::WouldBlock) if left.is_zero() => {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Err(TryLockError::WouldBlock) => {}
            }
            std::thread::sleep(PAUSE);
            left = left.saturating_sub(PAUSE);
        }
    }

    /// Before the first entry is set, so that a crash leaves nothing unrecorded.
    pub(super) fn begin(&self, root: &Path, rule: Rule) -> io::Result<()> {
        fs::write(self.file(root, rule), format!("{}\n", root.display()))
    }

    pub(super) fn done(&self, root: &Path, rule: Rule) -> io::Result<()> {
        let text = format!("{}\n{DONE}\n", root.display());
        fs::write(self.file(root, rule), text)
    }

    pub(super) fn is_done(&self, root: &Path, rule: Rule) -> bool {
        let text = fs::read_to_string(self.file(root, rule));
        text.is_ok_and(|text| text.lines().nth(1) == Some(DONE))
    }

    pub(super) fn forget(&self, root: &Path) {
        for rule in [Rule::Write, Rule::Contents] {
            let _ = fs::remove_file(self.file(root, rule));
        }
    }

    /// [`Self::forget`] for a directory only its own session uses (the copy of a code agent): its
    /// locks go too.
    pub(super) fn forget_own(&self, root: &Path) {
        self.forget(root);
        for rule in [Rule::Write, Rule::Contents] {
            let _ = fs::remove_file(self.lock_file(root, rule));
        }
    }

    /// The recorded directories, sorted, each once.
    pub(super) fn all(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| is_ours(&entry.file_name().to_string_lossy()))
            .filter_map(|entry| fs::read_to_string(entry.path()).ok())
            .filter_map(|text| text.lines().next().map(PathBuf::from))
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One hands out the rights and the others wait for it, also for a directory that is both; the
    /// next do nothing.
    #[test]
    fn one_at_a_time_sets_the_entries() {
        let data = tempfile::tempdir().unwrap();
        let records = Records::of(data.path());
        let root = data.path().join("root");
        for rule in [Rule::Write, Rule::Contents] {
            let lock = records.claim(&root, rule, WAIT).unwrap();
            assert!(lock.is_some());
            let (records, root) = (&records, &root);
            std::thread::scope(|scope| {
                let others: Vec<_> = (0..3)
                    .map(|_| {
                        scope.spawn(move || records.claim(root, rule, WAIT).unwrap().is_none())
                    })
                    .collect();
                std::thread::sleep(Duration::from_millis(200));
                assert!(others.iter().all(|other| !other.is_finished()), "they wait");
                records.done(root, rule).unwrap();
                drop(lock);
                assert!(others.into_iter().all(|other| other.join().unwrap()));
            });
        }
        assert_eq!(records.all(), std::slice::from_ref(&root));
        let files = || fs::read_dir(data.path().join(DIR)).unwrap().count();
        records.forget(&root);
        assert!(records.all().is_empty());
        assert_eq!(files(), 2, "the locks stay");
        records.forget_own(&root);
        assert_eq!(files(), 0);
    }

    /// Those who share the lock do not stop each other, but whoever wants it alone, and he stops them.
    #[test]
    fn a_shared_lock_stops_only_who_wants_it_alone() {
        let data = tempfile::tempdir().unwrap();
        let records = Records::of(data.path());
        let alone = || records.lock(data.path(), Rule::Write, Duration::ZERO);
        let share = || records.share(data.path(), Rule::Write, Duration::ZERO);
        let shared = [share().unwrap(), share().unwrap()];
        assert_eq!(alone().unwrap_err().kind(), io::ErrorKind::TimedOut);
        drop(shared);
        let lock = alone().unwrap();
        assert_eq!(share().unwrap_err().kind(), io::ErrorKind::TimedOut);
        drop(lock);
        assert!(share().is_ok());
    }

    /// A lock that is never let go does not stop the next one for ever.
    #[test]
    fn the_waiting_has_an_end() {
        let data = tempfile::tempdir().unwrap();
        let records = Records::of(data.path());
        let wait = Duration::from_millis(200);
        let held = records.claim(data.path(), Rule::Write, wait).unwrap();
        assert!(held.is_some());
        for wait in [Duration::ZERO, wait] {
            let refused = records.claim(data.path(), Rule::Write, wait).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::TimedOut);
        }
        drop(held);
        let next = records.claim(data.path(), Rule::Write, Duration::ZERO);
        assert!(next.unwrap().is_some());
    }

    /// Work that was cut short is not taken for done.
    #[test]
    fn what_was_cut_short_is_done_again() {
        let data = tempfile::tempdir().unwrap();
        let records = Records::of(data.path());
        for _ in 0..2 {
            let lock = records.claim(data.path(), Rule::Write, WAIT).unwrap();
            assert!(lock.is_some());
            assert!(!records.is_done(data.path(), Rule::Write));
            assert_eq!(records.all(), [data.path()], "clean knows it");
        }
    }
}
