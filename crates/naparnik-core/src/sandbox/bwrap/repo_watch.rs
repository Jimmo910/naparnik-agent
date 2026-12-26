//! The repository watch (Linux): a git repository a sandboxed command creates or changes, whose
//! settings run a program, is found right after the command and made harmless before the user's
//! own git (a shell prompt, an editor, the next `git status`) reads it.
//!
//! Why after and not before: bwrap can only mount over paths that exist, and a mount point over a
//! missing `.git` or `HEAD` would stay in the user's tree as an empty file or directory; so in a
//! project without `.git` (and in any directory without one) a command may create a repository
//! (`git init`, `git init --bare .`, or the files by hand) with `core.fsmonitor`, hooks or any
//! other setting that names a program, and git started outside the sandbox there runs it.
//!
//! How:
//! - a repository location is a `.git` entry (directory, `gitdir:` file or symlink) or a
//!   directory holding an entry named `HEAD` (any letter case; what git needs to take a directory
//!   for a bare repository), under the policy's git roots (the project and `[sandbox] writable`;
//!   `.git` directories and symlinks are not entered);
//! - the walk is incremental: each directory's stamp (device, inode, change time: a command can
//!   set a modification time back with `touch -d`, not a change time) is kept, and only a
//!   directory whose stamp changed, or a new one, is read again. On Windows, each directory is
//!   reread within the same walk budget because a last-write time alone cannot validate the cache;
//! - each location's findings ([`git_config::findings`]: config keys outside the allow-list,
//!   `commondir`, hooks) are taken before the command (when no other sandboxed command runs; so
//!   what the user or an approved unsandboxed command did in between is not counted) and after;
//! - a finding that was not there before: a location sandboxed commands of this session created
//!   is renamed out of git's way ([`block`]: `.git` to `.git.naparnik-blocked`, `HEAD` to
//!   `HEAD.naparnik-blocked`), one that existed before (the user's own repository or test
//!   fixture) stays, only a file of [`ADDED`] the command put into it is renamed; both are reported
//!   loudly to the user and the model;
//! - a repository of the user's ([`Own`]) that a command moved to another place stays with a warning
//!   when it has no other findings than at the start of the command; with new ones it is renamed
//!   too (the command could else move a fixture to `.git` and give it a program), and the warning
//!   says how to get it back;
//! - another command can still run and swap directories meanwhile: [`block`] looks at the location
//!   again before and after each rename, and gives a repository of the user's that got in the way its
//!   name back; what it cannot settle is reported, and the end of that command checks again;
//! - while a background command of the session runs ([`RepoWatch::background`]) nobody can tell
//!   whether a command or the user made a repository or a file of [`ADDED`], and that can last for
//!   hours: a finding during it, from whichever command, is reported and nothing is renamed;
//! - a clean new repository (what `git init` writes) is not reported.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::sandbox::git_config::{self, Findings};
use crate::sandbox::{SandboxNotice, SandboxPolicy, ScanLimits};

mod model_text;
mod own;
mod renames;
mod text;

use own::Own;
use renames::{Dir, Outcome, Rename, block, id_at};

/// The suffix given to what [`block`] renames.
pub const BLOCKED_SUFFIX: &str = ".naparnik-blocked";

/// Files of a git directory that git reads settings through and an ordinary repository does not have.
/// The Windows sandbox and bwrap can close only what exists; one a command adds to a repository that
/// was there before is renamed when it runs programs, and the repository is then as it was.
const ADDED: [&str; 2] = ["commondir", "config.worktree"];

/// What a command did to a repository (the report after it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoEvent {
    /// A repository the session's commands created has new findings; renamed out of git's way.
    Blocked {
        location: PathBuf,
        findings: Vec<String>,
        /// (old path, new path) of each rename.
        renamed: Vec<(PathBuf, PathBuf)>,
    },
    /// A repository of the user's that the command moved here has findings it did not have; renamed
    /// out of git's way.
    MovedBlocked {
        location: PathBuf,
        findings: Vec<String>,
        /// (old path, new path) of each rename.
        renamed: Vec<(PathBuf, PathBuf)>,
    },
    /// The same as one of these two, but it may still be active: a rename failed (why, from the OS), or the location
    /// kept changing.
    BlockFailed {
        location: PathBuf,
        findings: Vec<String>,
        /// The renames done before that.
        renamed: Vec<(PathBuf, PathBuf)>,
        error: String,
    },
    /// A repository that existed before got files of [`ADDED`]; renamed (old path, new path).
    Undone {
        location: PathBuf,
        renamed: Vec<(PathBuf, PathBuf)>,
    },
    /// A repository that existed before has (other) new findings; left as they are.
    Changed {
        location: PathBuf,
        findings: Vec<String>,
    },
    /// A repository appeared or changed while a background command ran, whoever did it; left as it
    /// is.
    Doubtful {
        location: PathBuf,
        findings: Vec<String>,
    },
    /// The walk went past its limit: nothing could be checked.
    Incomplete { limit: usize },
}

/// One directory as last read: its stamp, its subdirectories and the repository locations in it.
#[derive(Debug, Clone)]
struct DirState {
    stamp: DirStamp,
    subdirs: Vec<PathBuf>,
    locations: Vec<PathBuf>,
}

/// Device, inode and change time of a directory (Unix); elsewhere its modification time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirStamp(u64, u64, i64, i64);

impl DirStamp {
    fn can_reuse(self, current: Self) -> bool {
        !cfg!(windows) && self == current
    }

    /// The stamp of `path` when it is a directory (not a symlink).
    fn of(path: &Path) -> Option<Self> {
        let m = path.symlink_metadata().ok().filter(fs::Metadata::is_dir)?;
        Some(Self::new(&m))
    }

    #[cfg(unix)]
    fn new(m: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self(m.dev(), m.ino(), m.ctime(), m.ctime_nsec())
    }

    #[cfg(not(unix))]
    fn new(m: &fs::Metadata) -> Self {
        let since = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .unwrap_or_default();
        let secs = i64::try_from(since.as_secs()).unwrap_or(i64::MAX);
        Self(0, 0, secs, i64::from(since.subsec_nanos()))
    }
}

/// The findings of every repository location found.
type Snapshot = BTreeMap<PathBuf, Findings>;

#[derive(Debug, Default)]
struct State {
    dirs: HashMap<PathBuf, DirState>,
    /// The snapshot before the running commands (`None`: not taken, or past the limit).
    before: Option<Snapshot>,
    /// The files of [`ADDED`] the repositories of `before` do not have.
    absent: BTreeSet<PathBuf>,
    /// The user's repositories: those of the snapshots, but for `created` and `doubted`.
    own: Own,
    /// Sandboxed commands running now.
    running: usize,
    /// Locations that appeared during a sandboxed command of this session, none of them while a
    /// background command ran, and those [`block`] left something at.
    created: BTreeSet<PathBuf>,
    /// Locations that appeared or got findings while a background command ran.
    doubted: BTreeSet<PathBuf>,
    /// Background commands running now, sandboxed or not.
    background: usize,
    /// One ran at some time since `before` was taken.
    doubtful: bool,
}

impl State {
    /// Whose work the repository at `location` is, seen at the end of a command: it was not there
    /// before (`is_new`), or it has new findings.
    fn note(&mut self, location: &Path, is_new: bool, has_findings: bool) {
        if self.doubtful && (is_new || has_findings) {
            self.doubted.insert(location.to_path_buf());
        } else if is_new {
            self.created.insert(location.to_path_buf());
        }
    }

    /// A command must not leave its repository at `location` active: the session's commands created
    /// it, or put another one of the user's there.
    fn is_command_work(&self, location: &Path) -> bool {
        self.created.contains(location) || self.own.is_replaced(location)
    }
}

/// What the end of a command found and did.
#[derive(Default)]
struct Found {
    events: Vec<RepoEvent>,
    /// The locations given to [`block`], and whether something may still be there.
    blocked: Vec<(PathBuf, bool)>,
    /// The findings left after [`undo`].
    undone: Vec<(PathBuf, Findings)>,
}

impl Found {
    /// The repository at `location` has the findings `new` beside its `old` ones.
    fn handle(
        &mut self,
        state: &State,
        roots: &[PathBuf],
        location: &Path,
        old: Option<&Findings>,
        new: Vec<String>,
    ) {
        if state.doubtful {
            self.events.push(RepoEvent::Doubtful {
                location: location.to_path_buf(),
                findings: new,
            });
        } else if state.is_command_work(location) {
            let event = blocked_event(roots, location, new, &state.own);
            let is_hidden = matches!(
                event,
                RepoEvent::Blocked { .. } | RepoEvent::MovedBlocked { .. }
            );
            self.blocked.push((location.to_path_buf(), !is_hidden));
            self.events.push(event);
        } else {
            let is_absent = |path: &PathBuf| state.absent.contains(path);
            let hide = |path: &Path| hide_added(roots, path, &state.own);
            let (now, events) = undo(location, old, new, is_absent, hide);
            self.undone
                .extend(now.map(|now| (location.to_path_buf(), now)));
            self.events.extend(events);
        }
    }
}

/// The watch of one session (shared by its commands through the backend).
#[derive(Debug, Default)]
pub struct RepoWatch {
    state: Mutex<State>,
}

impl RepoWatch {
    /// A sandboxed command of `policy` is about to start: unless another one is running, the
    /// snapshot is taken now.
    pub fn command_starts(&self, policy: &SandboxPolicy, limits: ScanLimits) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let state = &mut *state;
        if state.running == 0 {
            state.before = refresh(&mut state.dirs, &policy.git_roots, limits);
            state.doubtful = state.background > 0;
            state.absent = state.before.as_ref().map(absent_files).unwrap_or_default();
            state.own.forget_places();
            if let Some(before) = &state.before {
                let strange = |at: &Path| state.created.contains(at) || state.doubted.contains(at);
                state.own.learn(before, strange);
            }
        }
        state.running += 1;
    }

    /// A background command starts (`true`) or has ended, after its [`Self::command_ended`].
    pub fn background(&self, starts: bool) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if starts {
            state.background += 1;
            state.doubtful = true;
        } else {
            state.background = state.background.saturating_sub(1);
            // Its listings were made beside a running command (see [`Self::command_ended`]).
            state.dirs.clear();
        }
    }

    /// `policy` got one more git root, the last of [`SandboxPolicy::extra_roots`]. A background
    /// command may still run: the repositories that are in that root already are not its work, so
    /// they join the snapshot; what it did in the other roots is still told.
    pub fn root_added(&self, policy: &SandboxPolicy, limits: ScanLimits) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let State {
            dirs,
            before,
            absent,
            own,
            created,
            doubted,
            ..
        } = &mut *state;
        let (Some(known), Some(added)) = (before.as_mut(), policy.extra_roots.last()) else {
            return;
        };
        let Some(mut joined) = refresh(dirs, &policy.git_roots, limits) else {
            *before = None;
            return;
        };
        let others = policy.git_roots.iter().filter(|root| *root != added);
        joined.retain(|location, _| {
            let elsewhere = others.clone().any(|root| location.starts_with(root));
            !elsewhere && !known.contains_key(location)
        });
        absent.extend(absent_files(&joined));
        own.learn(&joined, |at| created.contains(at) || doubted.contains(at));
        known.extend(joined);
    }

    /// A sandboxed command has ended: what is new since the snapshot, with the locations the
    /// session's commands created made harmless ([`block`]). Empty when nothing is.
    pub fn command_ended(&self, policy: &SandboxPolicy, limits: ScanLimits) -> Vec<RepoEvent> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let state = &mut *state;
        state.running = state.running.saturating_sub(1);
        let after = refresh(&mut state.dirs, &policy.git_roots, limits);
        let (Some(before), Some(mut after)) = (state.before.take(), after) else {
            state.before = None;
            state.dirs.clear();
            return vec![RepoEvent::Incomplete {
                limit: walk_limit(limits),
            }];
        };
        // A listing made beside a running command proves nothing: a change in the same tick of the
        // filesystem's clock leaves the stamp as it is. The next check reads everything again (not
        // beside a background command: that can last for hours, and nothing is renamed then).
        if state.running > 0 && !state.doubtful {
            state.dirs.clear();
        }
        let mut found = Found::default();
        for (location, findings) in &after {
            let old = before.get(location);
            let new = new_findings(findings, old);
            state.note(location, old.is_none(), !new.is_empty());
            if !new.is_empty() {
                found.handle(state, &policy.git_roots, location, old, new);
            }
        }
        after.extend(found.undone);
        state.created.retain(|at| after.contains_key(at));
        state.doubted.retain(|at| after.contains_key(at));
        // A blocked location is gone, or was reported once: a command that makes it again finds it
        // new again. What may be left there is never taken for the user's.
        for (location, is_left) in found.blocked {
            after.remove(&location);
            if is_left {
                state.created.insert(location);
            } else {
                state.created.remove(&location);
            }
        }
        let inside = inside_blocked(&found.events, limits);
        state.created.extend(inside.keys().cloned());
        after.extend(inside);
        // The next command (or the one still running) compares with what is there now.
        state.absent = absent_files(&after);
        state.before = Some(after);
        found.events
    }
}

/// Makes a repository a command created or moved harmless.
fn blocked_event(
    roots: &[PathBuf],
    location: &Path,
    findings: Vec<String>,
    own: &Own,
) -> RepoEvent {
    let is_moved = own.has(id_at(location));
    let (renamed, outcome) = block(roots, location, own);
    let location = location.to_path_buf();
    match outcome {
        Outcome::Failed(e) => RepoEvent::BlockFailed {
            location,
            findings,
            renamed,
            error: e.to_string(),
        },
        // The user's repository, moved here by the command.
        Outcome::Own if renamed.is_empty() => RepoEvent::Changed { location, findings },
        Outcome::Safe if is_moved => RepoEvent::MovedBlocked {
            location,
            findings,
            renamed,
        },
        Outcome::Own | Outcome::Safe => RepoEvent::Blocked {
            location,
            findings,
            renamed,
        },
    }
}

/// The git directories of submodules and worktrees in what `events` say was renamed: reported with
/// the repository around them, so the next check must not take them for new ones. Nothing else in a
/// renamed directory is left out: a command can write into it.
fn inside_blocked(events: &[RepoEvent], limits: ScanLimits) -> Snapshot {
    let renamed = events.iter().filter_map(|event| match event {
        RepoEvent::Blocked { renamed, .. } | RepoEvent::MovedBlocked { renamed, .. } => {
            renamed.first()
        }
        _ => None,
    });
    let roots: Vec<PathBuf> = renamed
        .flat_map(|(_, new)| ["modules", "worktrees"].map(|sub| new.join(sub)))
        .collect();
    refresh(&mut HashMap::new(), &roots, limits).unwrap_or_default()
}

/// What of `findings` was not there before (shown texts).
fn new_findings(findings: &Findings, old: Option<&Findings>) -> Vec<String> {
    findings
        .iter()
        .filter(|(key, _)| old.is_none_or(|old| !old.contains_key(*key)))
        .map(|(_, shown)| shown.clone())
        .collect()
}

/// The files of [`ADDED`] that the repositories of `snapshot` do not have.
fn absent_files(snapshot: &Snapshot) -> BTreeSet<PathBuf> {
    let git_dirs = snapshot
        .keys()
        .filter_map(|location| git_config::git_dir_of(location));
    git_dirs
        .flat_map(|dir| ADDED.map(|name| dir.join(name)))
        .filter(|path| path.symlink_metadata().is_err())
        .collect()
}

/// The repository at `location`, there before the command, has the findings `new`: renames the files
/// of [`ADDED`] behind them that were absent before, with `hide` ([`hide_added`]). Its findings after
/// that (`None`: nothing was renamed), and the events: what was renamed, and the new findings that are
/// left.
fn undo(
    location: &Path,
    old: Option<&Findings>,
    new: Vec<String>,
    is_absent: impl Fn(&PathBuf) -> bool,
    hide: impl Fn(&Path) -> Option<Rename>,
) -> (Option<Findings>, Vec<RepoEvent>) {
    let location = location.to_path_buf();
    let dir = git_config::git_dir_of(&location);
    let is_new = |path: &PathBuf| {
        let shown = path.display().to_string();
        is_absent(path) && new.iter().any(|finding| finding.starts_with(&shown))
    };
    let renamed: Vec<(PathBuf, PathBuf)> = dir
        .iter()
        .flat_map(|dir| ADDED.map(|name| dir.join(name)))
        .filter(is_new)
        // One that cannot be renamed stays a finding.
        .filter_map(|path| hide(&path))
        .collect();
    if renamed.is_empty() {
        let findings = new;
        return (None, vec![RepoEvent::Changed { location, findings }]);
    }
    let now = git_config::location_findings(&location);
    let findings = new_findings(&now, old);
    let mut events = vec![RepoEvent::Undone {
        location: location.clone(),
        renamed,
    }];
    if !findings.is_empty() {
        events.push(RepoEvent::Changed { location, findings });
    }
    (Some(now), events)
}

/// Renames a file of [`ADDED`] at `path` under `roots`: the old and the new path; `None` when it
/// stays (not under the roots, one the user's repository had, or the rename failed).
fn hide_added(roots: &[PathBuf], path: &Path, own: &Own) -> Option<Rename> {
    let name = path.file_name()?.to_str()?;
    let dir = Dir::reach(roots, path.parent()?).ok()?;
    let seen = id_at(&dir.here().join(name));
    if own.has_file(dir.id(), seen) {
        return None;
    }
    let hidden = dir.hide(name, seen, own).ok()?;
    Some(dir.shown(name, &hidden.name))
}

/// The notice of `events` for the model and the screen, one paragraph per event; `None` when
/// there are none.
pub fn notice(events: &[RepoEvent]) -> Option<SandboxNotice> {
    if events.is_empty() {
        return None;
    }
    let join = |each: fn(&RepoEvent) -> String| events.iter().map(each).collect::<Vec<_>>();
    Some(SandboxNotice {
        model: join(model_text::event).join("\n"),
        screen: join(text::event).join("\n"),
    })
}

/// How many directories and entries one walk looks at, at most: twice the project scan's limit
/// (the scan counts entries only, the walk also each directory it checks).
fn walk_limit(limits: ScanLimits) -> usize {
    limits.max_entries.saturating_mul(2)
}

/// The findings of every repository location under `roots`, reusing unchanged directory listings
/// only when their stamps are suitable for caching; `None` past [`walk_limit`].
fn refresh(
    dirs: &mut HashMap<PathBuf, DirState>,
    roots: &[PathBuf],
    limits: ScanLimits,
) -> Option<Snapshot> {
    let limit = walk_limit(limits);
    let mut seen = 0usize;
    let mut next = HashMap::new();
    let mut locations = Vec::new();
    let mut stack: Vec<PathBuf> = roots
        .iter()
        .filter(|root| !roots.iter().any(|o| o != *root && root.starts_with(o)))
        .cloned()
        .collect();
    stack.dedup();
    while let Some(dir) = stack.pop() {
        seen += 1;
        let Some(stamp) = DirStamp::of(&dir) else {
            continue;
        };
        let state = match dirs.get(&dir) {
            Some(old) if old.stamp.can_reuse(stamp) => Some(old.clone()),
            _ => read_dir_state(&dir, &mut seen),
        };
        if seen > limit {
            return None;
        }
        let Some(state) = state else {
            continue;
        };
        stack.extend(state.subdirs.iter().cloned());
        locations.extend(state.locations.iter().cloned());
        next.insert(dir, state);
    }
    *dirs = next;
    let snapshot = locations
        .into_iter()
        .map(|location| {
            let findings = git_config::location_findings(&location);
            (location, findings)
        })
        .collect();
    Some(snapshot)
}

/// `dir` read: its subdirectories (not `.git`, not symlinks) and repository locations; `seen`
/// counts its entries. The stamp and the listing are of one and the same directory, whatever a
/// command puts at the path meanwhile; `None` (nothing to keep) when it cannot be read.
fn read_dir_state(dir: &Path, seen: &mut usize) -> Option<DirState> {
    let open = Dir::open(dir).ok()?;
    let mut state = DirState {
        stamp: DirStamp::new(&open.metadata().ok()?),
        subdirs: Vec::new(),
        locations: Vec::new(),
    };
    let entries = fs::read_dir(open.here()).ok()?;
    let mut has_head = false;
    for entry in entries.flatten() {
        *seen += 1;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let key = crate::names::protected_key(&name);
        if key == crate::sandbox::git::GIT_DIR {
            state.locations.push(dir.join(entry.file_name()));
        } else if kind.is_dir() {
            state.subdirs.push(dir.join(entry.file_name()));
        } else if key == crate::sandbox::git::HEAD {
            has_head = true;
        }
    }
    if has_head {
        state.locations.push(dir.to_path_buf());
    }
    Some(state)
}

#[cfg(test)]
mod tests;
