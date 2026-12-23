//! See the parent module.

use std::collections::HashSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;

use naparnik_core::sandbox::bwrap::repo_watch::{self, RepoWatch};
use naparnik_core::sandbox::windows::{self, Closed, Plan, Problem, real_path, root_sid};
use naparnik_core::sandbox::{
    Availability, ProbeRunner, SandboxBackend, SandboxError, SandboxNotice, SandboxPolicy,
    ScanLimits, documents_dir,
};
use naparnik_winsandbox::{self as calls, Rule, Volume};

use super::CHILD_ARG;
use super::open_files;
use super::records::{Records, WAIT};
use crate::command::process::env_var;
use crate::command::windows_line::user_path;

/// The directory in the program's data directory that holds the sessions' temp directories.
const TEMP_DIR: &str = "sandbox-tmp";
/// The name of one: this, the process id, a random part.
const TEMP_PREFIX: &str = "naparnik-sandbox-";

/// Directories no write root may be or contain, by variable.
const SYSTEM_DIRS: [&str; 7] = [
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "SystemRoot",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
];
/// More of them, below `APPDATA`.
const STARTUP: &str = r"Microsoft\Windows\Start Menu\Programs\Startup";
/// And below the documents: the profiles of Windows PowerShell and PowerShell 7, which run at every
/// start of it.
const POWERSHELL: [&str; 2] = ["WindowsPowerShell", "PowerShell"];

/// What a session made for its commands.
#[derive(Debug)]
struct Session {
    temp: tempfile::TempDir,
    temp_sid: String,
    /// Write roots that go with the session (the copy of a code agent): their records too.
    passing: Vec<PathBuf>,
    /// The directories of [`Plan::kept`], open so that no command can rename them.
    held: Vec<(PathBuf, File)>,
    /// The closed directories looked through for files open to everybody, by root SID.
    searched: HashSet<(PathBuf, String)>,
    records: Records,
}

/// Runs commands under a token that may write only where the plan allows.
#[derive(Debug)]
pub struct WindowsBackend {
    /// Our own program.
    program: Option<PathBuf>,
    never: Vec<PathBuf>,
    session: Mutex<Option<Session>>,
    watch: RepoWatch,
}

impl WindowsBackend {
    pub fn new() -> Self {
        Self::with_program(std::env::current_exe().ok())
    }

    /// With `program` in place of the running one (tests: there it is the test itself).
    pub fn with_program(program: Option<PathBuf>) -> Self {
        let mut never: Vec<PathBuf> = SYSTEM_DIRS
            .iter()
            .filter_map(|name| env_var(name).map(PathBuf::from))
            .collect();
        never.extend(env_var("APPDATA").map(|dir| Path::new(&dir).join(STARTUP)));
        if let Some(documents) = documents_dir() {
            never.extend(POWERSHELL.map(|dir| documents.join(dir)));
        }
        // A command that could replace the program would run outside the sandbox next time.
        never.extend(program.clone());
        Self {
            program,
            // Also what is not there yet: a command could make it.
            never: never.iter().map(|dir| real_path(dir)).collect(),
            session: Mutex::default(),
            watch: RepoWatch::default(),
        }
    }

    /// The session, unless a thread is handing out rights for it now.
    fn idle(&self) -> Option<MutexGuard<'_, Option<Session>>> {
        match self.session.try_lock() {
            Ok(slot) => Some(slot),
            Err(TryLockError::Poisoned(slot)) => Some(slot.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// The plan for `policy`, when it can be carried out here. Changes nothing.
    fn check(&self, policy: &SandboxPolicy) -> Result<Plan, SandboxError> {
        let mut plan = windows::plan(policy, &self.never, ScanLimits::default())?;
        for root in &plan.roots {
            match calls::volume(root).map_err(|e| access_list(root, &e))? {
                Volume::Local => {}
                Volume::Network => return Err(Problem::Network(root.clone()).into()),
                Volume::NoAccessLists => return Err(Problem::NoAccessLists(root.clone()).into()),
            }
            calls::can_change(root).map_err(|e| access_list(root, &e))?;
        }
        plan.kept = with_access_lists(plan.kept)?;
        Ok(plan)
    }
}

impl Default for WindowsBackend {
    fn default() -> Self {
        Self::new()
    }
}

/// What `path` could not get: the entries of its access list or the integrity label.
pub(super) fn access_list(path: &Path, error: &std::io::Error) -> SandboxError {
    let (path, text) = (path.to_path_buf(), error.to_string());
    if calls::is_about_label(error) {
        return Problem::Label { path, error: text }.into();
    }
    Problem::AccessList { path, error: text }.into()
}

/// Why the entries of `path` cannot be set now ([`Records::claim`], [`Records::lock`]).
pub(super) fn not_claimed(path: &Path, error: &std::io::Error) -> SandboxError {
    if error.kind() == std::io::ErrorKind::TimedOut {
        return Problem::Waited(path.to_path_buf()).into();
    }
    access_list(path, error)
}

/// Those of `kept` whose access list we can change. A network drive or FAT is left out and not
/// refused: nothing there can be protected (README), and a company may keep `%APPDATA%` on a server.
fn with_access_lists(kept: Vec<PathBuf>) -> Result<Vec<PathBuf>, SandboxError> {
    let mut out = Vec::new();
    for dir in kept {
        if calls::volume(&dir).map_err(|e| access_list(&dir, &e))? == Volume::Local {
            calls::can_change(&dir).map_err(|e| access_list(&dir, &e))?;
            out.push(dir);
        }
    }
    Ok(out)
}

impl Session {
    fn open(policy: &SandboxPolicy) -> Result<Self, SandboxError> {
        calls::protect_this_process().map_err(|e| Problem::Protect(e.to_string()))?;
        let failed = |e: std::io::Error| Problem::Temp(e.to_string());
        if policy.data_dir.as_os_str().is_empty() {
            return Err(failed(std::io::ErrorKind::NotFound.into()).into());
        }
        let base = policy.data_dir.join(TEMP_DIR);
        fs::create_dir_all(&base).map_err(failed)?;
        remove_stale(&base);
        let temp = tempfile::Builder::new()
            .prefix(&format!("{TEMP_PREFIX}{}-", std::process::id()))
            .tempdir_in(&base)
            .map_err(failed)?;
        let path = fs::canonicalize(temp.path()).map_err(failed)?;
        let temp_sid = root_sid(&path);
        calls::apply(&path, &temp_sid, Rule::Write, false).map_err(|e| access_list(&path, &e))?;
        Ok(Self {
            temp,
            temp_sid,
            passing: Vec::new(),
            held: Vec::new(),
            searched: HashSet::new(),
            records: Records::of(&policy.data_dir),
        })
    }

    /// Closes [`Plan::kept`]: neither these directories nor what is in them can be removed or renamed
    /// by the user's right on the directory above.
    fn keep(&mut self, kept: &[PathBuf], wait: Duration) -> Result<(), SandboxError> {
        for dir in kept {
            let failed = |e: std::io::Error| access_list(dir, &e);
            if !self.held.iter().any(|(held, _)| held == dir) {
                let handle = calls::hold(dir).map_err(failed)?;
                self.held.push((dir.clone(), handle));
            }
            // Held until they are all set: agents share these directories.
            let lock = self.records.claim(dir, Rule::Contents, wait);
            let lock = lock.map_err(|e| not_claimed(dir, &e))?;
            calls::apply(dir, &root_sid(dir), Rule::Contents, lock.is_some()).map_err(failed)?;
            if lock.is_some() {
                self.records.done(dir, Rule::Contents).map_err(failed)?;
            }
        }
        Ok(())
    }

    /// Sets the entries and the integrity label of `rule` for the write root `root` on `path`. The caller
    /// holds the lock of the root alone: two sessions at once would take the right to set the label from each
    /// other. `is_new`: everything is set. Otherwise only what is missing, and until that is done, the
    /// record does not say so: a crash leaves the work to the next session.
    fn set(&self, path: &Path, root: &Path, rule: Rule, is_new: bool) -> Result<(), SandboxError> {
        let sid = root_sid(root);
        let failed = |e: std::io::Error| access_list(path, &e);
        if is_new {
            calls::apply(path, &sid, rule, true).map_err(failed)?;
            return Ok(());
        }
        if calls::is_set(path, &sid, rule).map_err(failed)? {
            return Ok(());
        }
        self.records.begin(root, Rule::Write).map_err(failed)?;
        calls::apply(path, &sid, rule, false).map_err(failed)?;
        self.records.done(root, Rule::Write).map_err(failed)
    }

    /// Sets the access lists and integrity labels of `plan`: the first time on a directory Windows passes them
    /// on to everything below, which takes a while in a large one; after that only what is
    /// missing is set (git replaces its config file, and the new one has no entry).
    /// `wait`: for another session that sets the same ones. All locks of the roots are held to the end:
    /// `sandbox clean` in between would leave the command with a part of the bans.
    fn carry_out(
        &mut self,
        plan: &Plan,
        policy: &SandboxPolicy,
        wait: Duration,
    ) -> Result<(), SandboxError> {
        for (path, _) in self.unsearched(plan) {
            open_files::count(&path, open_files::MAX_OBJECTS)?;
        }
        make(&plan.make)?;
        let held = self.hold_roots(plan, wait)?;
        self.keep(&plan.kept, wait)?;
        for new in held.iter().filter(|one| one.state == State::New) {
            let begun = self.records.begin(new.root, Rule::Write);
            begun.map_err(|e| access_list(new.root, &e))?;
            if new.root.starts_with(&policy.data_dir) {
                self.passing.push(new.root.clone());
            }
        }
        self.set_roots(plan, &held)?;
        for new in held.iter().filter(|one| one.state == State::New) {
            let done = self.records.done(new.root, Rule::Write);
            done.map_err(|e| access_list(new.root, &e))?;
        }
        Ok(())
    }

    /// Sets what is missing in the roots of `held` that lack something.
    fn set_roots(&mut self, plan: &Plan, held: &[HeldRoot]) -> Result<(), SandboxError> {
        let lacking: Vec<&HeldRoot> = held.iter().filter(|one| one.lacks_something()).collect();
        // Closed first: what a root allows below must never be there without them.
        for (path, how) in &plan.protected {
            for one in lacking.iter().filter(|one| path.starts_with(one.root)) {
                self.set(path, one.root, rule_of(*how), one.state == State::New)?;
            }
        }
        self.close_open_files(plan, &lacking)?;
        for one in lacking {
            self.set(one.root, one.root, Rule::Write, one.state == State::New)?;
        }
        Ok(())
    }

    /// The write roots, each with its lock: shared with other commands when everything is there, so that
    /// they do not wait while we hand out rights in another root, and ours alone when something is missing.
    fn hold_roots<'a>(
        &self,
        plan: &'a Plan,
        wait: Duration,
    ) -> Result<Vec<HeldRoot<'a>>, SandboxError> {
        let mut roots: Vec<&PathBuf> = plan.roots.iter().collect();
        // In the same order everywhere: two sessions never wait for each other.
        roots.sort();
        let mut alone: Vec<&PathBuf> = Vec::new();
        loop {
            let held = self.lock_roots(&roots, &alone, wait)?;
            let known = alone.len();
            for shared in held.iter().filter(|one| !one.lacks_something()) {
                if self.lacks(plan, shared.root)? {
                    alone.push(shared.root);
                }
            }
            if alone.len() == known {
                return Ok(held);
            }
            // A shared lock does not become ours alone while we keep it: two commands would wait for each
            // other. All are let go and taken again in order; what is missing is asked again under them.
            drop(held);
        }
    }

    /// Takes the locks of `roots` in this order, those of `alone` not shared.
    fn lock_roots<'a>(
        &self,
        roots: &[&'a PathBuf],
        alone: &[&PathBuf],
        wait: Duration,
    ) -> Result<Vec<HeldRoot<'a>>, SandboxError> {
        let mut held = Vec::new();
        for &root in roots {
            let is_alone = alone.contains(&root);
            let lock = if is_alone {
                self.records.lock(root, Rule::Write, wait)
            } else {
                self.records.share(root, Rule::Write, wait)
            };
            let lock = lock.map_err(|e| not_claimed(root, &e))?;
            let state = if !is_alone {
                State::Finished
            } else if self.records.is_done(root, Rule::Write) {
                State::Lacking
            } else {
                State::New
            };
            held.push(HeldRoot {
                root,
                state,
                _lock: lock,
            });
        }
        Ok(held)
    }

    /// Something a command needs in `root` is not there. Changes nothing.
    fn lacks(&self, plan: &Plan, root: &Path) -> Result<bool, SandboxError> {
        if !self.records.is_done(root, Rule::Write) {
            return Ok(true);
        }
        let sid = root_sid(root);
        let closed = plan.protected.iter();
        let closed = closed.filter(|(path, _)| path.starts_with(root));
        let closed = closed.map(|(path, how)| (path.as_path(), rule_of(*how)));
        for (path, rule) in closed.chain([(root, Rule::Write)]) {
            if !calls::is_set(path, &sid, rule).map_err(|e| access_list(path, &e))? {
                return Ok(true);
            }
        }
        self.has_open_files(plan, &sid)
    }
}

/// How [`Closed`] is set.
fn rule_of(how: Closed) -> Rule {
    match how {
        Closed::Whole => Rule::ReadOnly,
        Closed::Name => Rule::Keep,
    }
}

/// A write root nobody else changes or cleans while this is there.
struct HeldRoot<'a> {
    root: &'a PathBuf,
    state: State,
    _lock: File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Everything is there; the lock is shared.
    Finished,
    /// Something was missing, though the record says "done"; the lock is ours alone.
    Lacking,
    /// Its entries have never all been set; the lock is ours alone.
    New,
}

impl HeldRoot<'_> {
    fn lacks_something(&self) -> bool {
        self.state != State::Finished
    }
}

/// The session's temp directory goes with it.
impl Drop for Session {
    fn drop(&mut self) {
        for root in &self.passing {
            self.records.forget_own(root);
        }
    }
}

/// Makes the directories `dirs`, unless they are there.
fn make(dirs: &[PathBuf]) -> Result<(), SandboxError> {
    for dir in dirs {
        match fs::create_dir(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(access_list(dir, &e));
            }
            _ => {}
        }
    }
    Ok(())
}

impl Session {
    /// The closed directories not looked through yet, by root SID.
    fn unsearched(&self, plan: &Plan) -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        for (path, how) in &plan.protected {
            if *how == Closed::Whole && path.is_dir() {
                let keys = plan
                    .roots_of(path)
                    .map(|root| (path.clone(), root_sid(root)));
                out.extend(keys.filter(|key| !self.searched.contains(key)));
            }
        }
        out
    }

    /// [`Self::close_open_files`] has something to close for the root with the SID `sid`.
    fn has_open_files(&self, plan: &Plan, sid: &str) -> Result<bool, SandboxError> {
        for (path, its) in self.unsearched(plan) {
            if its == sid && open_files::is_any_open(&path, sid, open_files::MAX_OBJECTS)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Closes what is open to everybody inside the closed directories ([`open_files`]): once in a
    /// session for each, a command cannot open anything there. In a root that is not among `lacking` nothing
    /// is open: [`Self::lacks`] has looked there under the same lock.
    fn close_open_files(&mut self, plan: &Plan, lacking: &[&HeldRoot]) -> Result<(), SandboxError> {
        let sids: Vec<String> = lacking.iter().map(|one| root_sid(one.root)).collect();
        for key in self.unsearched(plan) {
            if sids.contains(&key.1) {
                open_files::close(&key.0, &key.1, open_files::MAX_OBJECTS)?;
            }
            self.searched.insert(key);
        }
        Ok(())
    }
}

/// Removes the temp directories in `base` of sessions whose process is gone.
pub(super) fn remove_stale(base: &Path) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let pid = name
            .strip_prefix(TEMP_PREFIX)
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse().ok());
        let real = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if real && pid.is_some_and(|pid| !calls::is_running(pid)) {
            // Best effort: the next session tries again.
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// The base of the sessions' temp directories.
pub(super) fn temp_base(data_dir: &Path) -> PathBuf {
    data_dir.join(TEMP_DIR)
}

/// `path` as an argument.
fn argument(path: &Path) -> Result<String, SandboxError> {
    let text = user_path(path).into_os_string().into_string();
    text.map_err(|_| SandboxError::UnsafePath(path.to_path_buf()))
}

impl SandboxBackend for WindowsBackend {
    fn name(&self) -> &'static str {
        windows::NAME
    }

    /// Always: the user switched it on, so what is in the way refuses the commands
    /// ([`Self::wrap`]) and never lets them run without it.
    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        let program = self.program.as_deref().ok_or(Problem::Program)?;
        let plan = self.check(policy)?;
        let mut slot = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        let open = match slot.take() {
            Some(open) => open,
            None => Session::open(policy)?,
        };
        let session = slot.insert(open);
        session.carry_out(&plan, policy, WAIT)?;
        let mut sids = vec![session.temp_sid.clone()];
        sids.extend(plan.roots.iter().map(|root| root_sid(root)));
        let mut out = vec![
            argument(program)?,
            CHILD_ARG.to_owned(),
            argument(session.temp.path())?,
            sids.join(","),
        ];
        out.extend(argv.iter().cloned());
        Ok(out)
    }

    fn preflight(&self, policy: &SandboxPolicy) -> Result<(), SandboxError> {
        self.program.as_ref().ok_or(Problem::Program)?;
        self.check(policy).map(drop)
    }

    fn denial_markers(&self) -> &'static [&'static str] {
        windows::DENIAL_MARKERS
    }

    fn writes_only(&self) -> bool {
        true
    }

    /// Removes the session's temp directory and lets go of the held ones. The entries on
    /// the project stay: the next session needs them, and setting them again takes long in a large project.
    fn close(&self) {
        // Rights may still be handed out for an interrupted command, maybe for minutes. The end of the
        // session does not wait for it: `CommandSandbox` closes once more after that, and when the
        // program is gone before, the next session removes what is left.
        drop(self.idle().and_then(|mut slot| slot.take()));
    }

    /// Sets the access lists of an added directory now: in a large one it takes a while. Before the
    /// first command there is nothing to do yet. Waits for nobody: what another command or another
    /// naparnik is in the way of, the next command does before it starts ([`Self::wrap`]).
    fn policy_changed(&self, policy: &SandboxPolicy) -> Result<(), SandboxError> {
        if let Some(mut slot) = self.idle()
            && let Some(session) = slot.as_mut()
        {
            let plan = self.check(policy)?;
            match session.carry_out(&plan, policy, Duration::ZERO) {
                Ok(()) | Err(SandboxError::Windows(Problem::Waited(_))) => {}
                Err(e) => return Err(e),
            }
        }
        self.watch.root_added(policy, ScanLimits::default());
        Ok(())
    }

    fn is_busy(&self) -> bool {
        self.idle().is_none()
    }

    fn background(&self, starts: bool) {
        self.watch.background(starts);
    }

    fn command_starts(&self, policy: &SandboxPolicy) {
        self.watch.command_starts(policy, ScanLimits::default());
    }

    /// An entry can close only what exists: a repository the command made is looked at now.
    fn command_ended(&self, policy: &SandboxPolicy) -> Option<SandboxNotice> {
        repo_watch::notice(&self.watch.command_ended(policy, ScanLimits::default()))
    }
}

#[cfg(test)]
mod tests;
