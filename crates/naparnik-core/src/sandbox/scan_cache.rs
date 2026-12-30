//! The session's cache of the walks a backend that needs concrete paths (bwrap) makes before a
//! command: [`SandboxPolicy::project_secrets`] and the repositories under the git roots
//! ([`super::git::git_entries`]), one [`ProjectScan`] reused by the next commands instead of
//! walking the project before each.
//!
//! A cached result (the paths, or the refusal past [`ScanLimits`]) is used again only while all
//! of these hold, otherwise both walks are made again:
//! - nothing invalidated it: the program's own edits (`edit_file`, `write_file`) and every
//!   command run outside the sandbox (an approved `unsandboxed` call) do, through
//!   [`super::CommandSandbox::files_changed`];
//! - it was made for the same roots: a command prepared with the old policy while a directory is
//!   added ([`super::CommandSandbox::add_root`]) may leave its scan behind, without the secrets of
//!   that directory;
//! - it was made for the same read-only search ([`view::Search`]): what a command sees depends on
//!   the program it starts;
//! - every path it lists (secrets and `.git` entries) and every directory between it and the
//!   write root it lies in (the root itself not) is still the same file system object with the
//!   same modification time as when it was walked ([`Stamp`]: device, inode, mtime); a missing
//!   one, a replaced one (renamed away and made again) or a changed directory (an entry added,
//!   removed or renamed in it) makes the next command walk again. Under bwrap a sandboxed
//!   command cannot rename those directories anyway ([`super::bwrap`]: they are mount points);
//!   this catches what changed them from outside;
//! - it has served fewer than [`SCAN_REUSES`] commands: a secret file the user creates outside
//!   the program during a session is hidden at the latest that many commands later (the program
//!   reads no clock here, so the time to live is counted in commands); the same bound holds for
//!   a repository created in a subdirectory (which bwrap does not cover anyway, see
//!   [`super::git`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use super::{SandboxError, SandboxPolicy, ScanLimits, bwrap::view, git};

/// How many commands one scan serves after the one it was made for.
pub const SCAN_REUSES: usize = 10;

/// What the walks before a command found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectScan {
    /// [`SandboxPolicy::project_secrets`].
    pub secrets: Vec<PathBuf>,
    /// [`git::git_entries`] of [`SandboxPolicy::git_roots`] (empty when there are none), then
    /// [`git::parent_entries`] and [`git::linked_dirs`] of [`SandboxPolicy::linked_git`].
    pub git: Vec<PathBuf>,
    /// Socket files under the scanned write roots. The next walk picks up new or moved
    /// sockets. Until then the socket filter closes them
    /// ([`super::bwrap::seccomp`]).
    pub sockets: Vec<PathBuf>,
}

impl ProjectScan {
    /// Both walks for `policy` within `limits` (each walk has the limits on its own).
    pub fn walk(policy: &SandboxPolicy, limits: ScanLimits) -> Result<Self, SandboxError> {
        Self::walk_in(policy, limits, &view::searched(policy, None, &[]))
    }

    pub(super) fn walk_in(
        policy: &SandboxPolicy,
        limits: ScanLimits,
        search: &view::Search,
    ) -> Result<Self, SandboxError> {
        let (secrets, sockets) = policy.secrets_and_sockets(limits, search)?;
        let mut git = if policy.git_roots.is_empty() {
            Vec::new()
        } else {
            git::git_entries_with(&policy.git_roots, limits, policy.directory_probe)?
        };
        let parents = git::parent_entries(policy)?;
        let linked = git::linked_dirs(&policy.linked_git)?;
        for dir in parents.into_iter().chain(linked) {
            if !git.contains(&dir) {
                git.push(dir);
            }
        }
        Ok(Self {
            secrets,
            git,
            sockets,
        })
    }
}

/// What identifies a file system object and its last change: device, inode and modification
/// time (seconds and nanoseconds) on Unix; elsewhere the modification time, length and kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    dev: u64,
    ino: u64,
    mtime: i64,
    nsec: i64,
}

impl Stamp {
    /// The stamp of `path` itself (a symlink is not followed); `None`: it does not exist.
    #[cfg(unix)]
    pub fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = path.symlink_metadata().ok()?;
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mtime: meta.mtime(),
            nsec: meta.mtime_nsec(),
        })
    }

    /// The stamp of `path` itself (a symlink is not followed); `None`: it does not exist.
    #[cfg(not(unix))]
    pub fn of(path: &Path) -> Option<Self> {
        let meta = path.symlink_metadata().ok()?;
        let since = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .unwrap_or_default();
        Some(Self {
            dev: u64::from(meta.is_dir()),
            ino: meta.len(),
            mtime: i64::try_from(since.as_secs()).unwrap_or(i64::MAX),
            nsec: i64::from(since.subsec_nanos()),
        })
    }
}

/// The stamps of every path `scan` lists and of each directory between it and the nearest of
/// `roots` above it (the root not included; a path under none of them: only the path itself).
fn stamps(scan: &ProjectScan, roots: &[&Path]) -> BTreeMap<PathBuf, Option<Stamp>> {
    let mut out = BTreeMap::new();
    for path in scan.secrets.iter().chain(&scan.git) {
        let under_root = roots.iter().any(|root| path.starts_with(root));
        for dir in path.ancestors() {
            if roots.contains(&dir) || out.contains_key(dir) {
                break;
            }
            out.insert(dir.to_path_buf(), Stamp::of(dir));
            if !under_root {
                break;
            }
        }
    }
    out
}

#[derive(Debug)]
struct Cached {
    result: Result<ProjectScan, SandboxError>,
    /// The [`roots`] it was made for.
    roots: Vec<PathBuf>,
    /// Read-only paths vary with the program and the places shown at launch.
    search: view::Search,
    uses_left: usize,
    /// [`stamps`] at the time of the walk (empty for a refusal).
    stamps: BTreeMap<PathBuf, Option<Stamp>>,
}

impl Cached {
    /// Still usable for `roots`: uses left and every stamp unchanged.
    fn fresh(&self, roots: &[&Path], search: &view::Search) -> bool {
        self.uses_left > 0
            && self.roots == roots
            && self.search == *search
            && self
                .stamps
                .iter()
                .all(|(path, stamp)| Stamp::of(path) == *stamp)
    }
}

/// The roots a scan of `policy` stops its stamps at: the project root, the write roots and the
/// git roots, including the parts with additional project rules for an agent.
fn roots(policy: &SandboxPolicy) -> Vec<&Path> {
    std::iter::once(&policy.project_root)
        .chain(&policy.write_roots)
        .chain(&policy.git_roots)
        .chain(&policy.restricted_roots)
        .map(PathBuf::as_path)
        .collect()
}

/// The cache of one session (shared by every command through the session's backend).
#[derive(Debug, Default)]
pub struct SecretsCache {
    state: Mutex<Option<Cached>>,
    /// Walks made so far (tests count them).
    scans: AtomicUsize,
}

impl SecretsCache {
    /// The [`ProjectScan`] of `policy` with `limits`, from the cache when it is still usable.
    pub fn scan(
        &self,
        policy: &SandboxPolicy,
        limits: ScanLimits,
    ) -> Result<ProjectScan, SandboxError> {
        self.scan_in(policy, limits, view::searched(policy, None, &[]))
    }

    pub(super) fn scan_in(
        &self,
        policy: &SandboxPolicy,
        limits: ScanLimits,
        search: view::Search,
    ) -> Result<ProjectScan, SandboxError> {
        let roots = roots(policy);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = state.as_mut().filter(|c| c.fresh(&roots, &search)) {
            cached.uses_left -= 1;
            return cached.result.clone();
        }
        self.scans.fetch_add(1, Ordering::Relaxed);
        let result = ProjectScan::walk_in(policy, limits, &search);
        if matches!(result, Err(SandboxError::ScanDirectory(_))) {
            *state = None;
            return result;
        }
        let stamps = match &result {
            Ok(scan) => stamps(scan, &roots),
            Err(_) => BTreeMap::new(),
        };
        *state = Some(Cached {
            result: result.clone(),
            roots: roots.into_iter().map(Path::to_path_buf).collect(),
            search,
            uses_left: SCAN_REUSES,
            stamps,
        });
        result
    }

    /// Forget the cached result: the next command walks the project again.
    pub fn invalidate(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// How many times the project was walked (both walks count as one).
    pub fn scans(&self) -> usize {
        self.scans.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::permissions::SECRET_NAMES;

    fn project() -> (tempfile::TempDir, SandboxPolicy) {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::write(root.join("conf/.env"), "x").unwrap();
        let policy = SandboxPolicy {
            project_root: root,
            secret_names: SECRET_NAMES,
            ..SandboxPolicy::default()
        };
        (tmp, policy)
    }

    /// The second command does not walk the project again; an invalidation (the program's own
    /// edit) does.
    #[test]
    fn a_scan_is_reused_until_invalidated() {
        let (_tmp, policy) = project();
        let cache = SecretsCache::default();
        let first = cache.scan(&policy, ScanLimits::default()).unwrap().secrets;
        assert_eq!(first, [policy.project_root.join("conf/.env")]);
        assert_eq!(
            cache.scan(&policy, ScanLimits::default()).unwrap().secrets,
            first
        );
        assert_eq!(cache.scans(), 1);
        fs::write(policy.project_root.join("new.key"), "k").unwrap();
        cache.invalidate();
        let again = cache.scan(&policy, ScanLimits::default()).unwrap().secrets;
        assert_eq!(cache.scans(), 2);
        assert_eq!(again.len(), 2, "{again:?}");
    }

    /// A listed secret that moved (a renamed directory) makes the next command walk again, so
    /// the secret is hidden at its new path.
    #[test]
    fn a_moved_secret_makes_the_cache_stale() {
        let (_tmp, policy) = project();
        let cache = SecretsCache::default();
        cache.scan(&policy, ScanLimits::default()).unwrap();
        let root = &policy.project_root;
        fs::rename(root.join("conf"), root.join("conf2")).unwrap();
        let found = cache.scan(&policy, ScanLimits::default()).unwrap().secrets;
        assert_eq!(found, [root.join("conf2/.env")]);
        assert_eq!(cache.scans(), 2);
    }

    /// The directory with a secret is renamed and a look-alike put in its place (the listed
    /// path exists again, as a new file): the stamps differ, so the next command walks again and
    /// finds the secret at its new path. A new entry in a directory between a listed path and
    /// the root (its mtime changes) does the same; a change elsewhere does not.
    #[test]
    fn a_replaced_parent_makes_the_cache_stale() {
        let (_tmp, policy) = project();
        let root = &policy.project_root;
        fs::create_dir_all(root.join("other")).unwrap();
        let cache = SecretsCache::default();
        cache.scan(&policy, ScanLimits::default()).unwrap();
        fs::rename(root.join("conf"), root.join("conf2")).unwrap();
        fs::create_dir(root.join("conf")).unwrap();
        fs::write(root.join("conf/.env"), "").unwrap();
        let found = cache.scan(&policy, ScanLimits::default()).unwrap().secrets;
        assert_eq!(found, [root.join("conf/.env"), root.join("conf2/.env")]);
        assert_eq!(cache.scans(), 2);
        fs::write(root.join("other/plain.txt"), "p").unwrap();
        fs::write(root.join("top.txt"), "t").unwrap();
        cache.scan(&policy, ScanLimits::default()).unwrap();
        assert_eq!(cache.scans(), 2, "a change outside the stamped paths");
        let moved = root.join("conf2");
        let cached_dir = Stamp::of(&moved).unwrap();
        let modified = moved.symlink_metadata().unwrap().modified().unwrap();
        fs::write(moved.join("new.txt"), "n").unwrap();
        // An immediate create need not change the directory mtime visible to the test.
        let distinct = modified + std::time::Duration::from_secs(120);
        fs::set_times(&moved, fs::FileTimes::new().set_modified(distinct)).unwrap();
        let changed_dir = Stamp::of(&moved).unwrap();
        assert!(
            changed_dir != cached_dir,
            "fixture directory stamp did not change"
        );
        cache.scan(&policy, ScanLimits::default()).unwrap();
        assert_eq!(cache.scans(), 3);
    }

    /// The git walk shares the cache: its `.git` entries are reused with the secrets, a nested
    /// repository that moved makes the cache stale, an invalidation finds a new one.
    #[test]
    fn git_entries_share_the_cache() {
        let (_tmp, mut policy) = project();
        let root = policy.project_root.clone();
        policy.git_roots = vec![root.clone()];
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("sub/.git")).unwrap();
        let cache = SecretsCache::default();
        let first = cache.scan(&policy, ScanLimits::default()).unwrap();
        assert_eq!(first.git, [root.join(".git"), root.join("sub/.git")]);
        assert_eq!(first.secrets, [root.join("conf/.env")]);
        fs::create_dir_all(root.join("new/.git")).unwrap();
        assert_eq!(cache.scan(&policy, ScanLimits::default()).unwrap(), first);
        assert_eq!(cache.scans(), 1);
        fs::rename(root.join("sub"), root.join("sub2")).unwrap();
        let moved = cache.scan(&policy, ScanLimits::default()).unwrap();
        assert_eq!(cache.scans(), 2);
        assert_eq!(
            moved.git,
            [
                root.join(".git"),
                root.join("new/.git"),
                root.join("sub2/.git")
            ]
        );
        fs::create_dir_all(root.join("third/.git")).unwrap();
        cache.invalidate();
        let again = cache.scan(&policy, ScanLimits::default()).unwrap();
        assert_eq!(cache.scans(), 3);
        assert!(again.git.contains(&root.join("third/.git")), "{again:?}");
    }

    /// A command prepared before a directory was added leaves a scan without its secrets: the next
    /// command, which sees the directory, walks again.
    #[test]
    fn a_scan_for_other_roots_is_not_reused() {
        let (_tmp, policy) = project();
        let other = tempfile::tempdir().unwrap();
        let lib = fs::canonicalize(other.path()).unwrap();
        fs::write(lib.join("lib.key"), "k").unwrap();
        let mut wider = policy.clone();
        wider.add_root(&lib, None);
        let cache = SecretsCache::default();
        let before = cache.scan(&policy, ScanLimits::default()).unwrap();
        assert!(!before.secrets.contains(&lib.join("lib.key")));
        let after = cache.scan(&wider, ScanLimits::default()).unwrap();
        assert!(after.secrets.contains(&lib.join("lib.key")), "{after:?}");
        assert_eq!(cache.scans(), 2);
    }

    /// One scan serves [`SCAN_REUSES`] more commands, then the project is walked again; a
    /// refusal past the limits is cached the same way.
    #[test]
    fn a_scan_serves_a_bounded_number_of_commands() {
        let (_tmp, policy) = project();
        let cache = SecretsCache::default();
        for _ in 0..=SCAN_REUSES {
            cache.scan(&policy, ScanLimits::default()).unwrap();
        }
        assert_eq!(cache.scans(), 1);
        cache.scan(&policy, ScanLimits::default()).unwrap();
        assert_eq!(cache.scans(), 2);
        let tight = ScanLimits {
            max_entries: 1,
            max_found: 10,
        };
        cache.invalidate();
        for _ in 0..3 {
            assert_eq!(
                cache.scan(&policy, tight),
                Err(SandboxError::TooManyEntries { limit: 1 })
            );
        }
        assert_eq!(cache.scans(), 3);
    }
}
