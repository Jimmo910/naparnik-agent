//! The Windows sandbox (`[sandbox] windows = true`), as decisions: what a command may write and
//! what stays closed inside that. The calls are in `naparnik-winsandbox`, the backend that brings
//! both together in `naparnik_tools::command`.
//!
//! How it works: a command runs under a copy of the user's token that may write only where an
//! access list names one of the token's extra SIDs. Every write root has a SID of its own, made
//! from its path ([`root_sid`]), and gets an entry that lets this SID write ([`Plan::roots`]);
//! inside the roots, entries that deny it protect what decides what runs later outside the sandbox
//! ([`Plan::protected`]). Outside them nothing can be written, but these SIDs do not stop the
//! user's right to delete the children of a directory, so it is denied where our own files are ([`Plan::kept`]).
//! No account has these SIDs, so an entry left behind gives nobody anything; `naparnik sandbox clean` takes them away.
//!
//! A command also runs at the low integrity level. So it cannot attach to the console of another
//! program, and changes only what has the low label: the write roots get it, and what is closed
//! inside them gets the medium one. Unlike the entries, a label left behind does something: other
//! programs of the low level may write there, and a program started from there gets the low level.
//!
//! What it does NOT do: it does not close the network, and commands read everything the user can
//! read. On a network drive the server decides by the user's logon, which our token does not change;
//! commands can end other programs of the user. Outside the roots the low level keeps files from being
//! removed, but probably not where the low label is and the user may delete the children of the
//! directory: in another project with a sandbox. An entry closes only
//! what exists: files that decide what runs later and are not there yet can be made.
//! It guards against mistakes, not against a hostile program: one can ask a service of the
//! system (the task scheduler, WMI) to start a process outside. So
//! [`super::CommandSandbox::is_isolating`] is false for it.
//!
//! Write roots are the project, the directories added to it and `[sandbox] writable`; the system temp directory is not one, a
//! session has its own.

use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use super::git::{GIT_WRITE_DENY, git_entries};
use super::{SandboxError, SandboxPolicy, ScanLimits};

mod model_text;
mod text;

pub(super) use model_text::denial_hint;
pub(crate) use model_text::preamble;
pub use text::DENIAL_MARKERS;
pub(super) use text::led_out;
pub(super) use text::{BUSY, SHELL_REFUSED, SLOW, STATE, SWITCHED_OFF};

/// The backend's name in the status line.
pub const NAME: &str = "windows";

/// What all our SIDs start with: no account of any computer or domain (the two numbers are the
/// letters "naparnik").
const SID_PREFIX: &str = "S-1-5-21-1851879521-1919838571-";

/// What the shell of Git for Windows prints when it cannot start under our token (the runtime of
/// MSYS2 and Cygwin). At the low integrity level it may not make its directory of shared objects. Without
/// that level it came one step further (`sigproc_init`): it makes a named pipe open to the user, the
/// administrators and the system only and at once opens it for writing, which our token may do only where
/// one of its extra SIDs is named. The user's SID among them would open the whole profile to writing, so
/// this stays a limitation.
const SHELL_FAILED: [&str; 2] = ["NtCreateDirectoryObject(", "couldn't create signal pipe"];

/// A program of MSYS2 or Cygwin (`sh`, `bash`, a git hook) could not start in the sandbox.
pub(super) fn shell_refused(output: &str) -> bool {
    SHELL_FAILED.iter().any(|failed| output.contains(failed))
}

/// The directory of hooks in a git directory: made when it is missing, so that it can be closed.
const HOOKS: &str = "hooks";

/// Why no command can run in the Windows sandbox here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The write root is a whole drive.
    Drive(PathBuf),
    /// The write root is on a network drive.
    Network(PathBuf),
    /// The write root is on a volume without access lists (FAT, exFAT).
    NoAccessLists(PathBuf),
    /// The write root is or contains a path commands must never write.
    Contains { root: PathBuf, path: PathBuf },
    /// A link in place of something that must stay closed.
    Link(PathBuf),
    /// The write root leads elsewhere than when the session started.
    Moved(PathBuf),
    /// The access list of the path cannot be read or changed (the OS error).
    AccessList { path: PathBuf, error: String },
    /// The integrity label of the path cannot be set (the OS error).
    Label { path: PathBuf, error: String },
    /// Another session has been setting the access lists of the path for too long.
    Waited(PathBuf),
    /// The closed directory holds more than can be looked through for files open to everybody.
    TooManyClosed { path: PathBuf, limit: usize },
    /// The session's temp directory cannot be made (the OS error).
    Temp(String),
    /// The program could not close its own memory to commands (the OS error).
    Protect(String),
    /// The program cannot find its own file to start commands with.
    Program,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&text::problem(self))
    }
}

impl Problem {
    /// The reason in a tool result (English).
    pub(super) fn model(&self) -> String {
        model_text::problem(self)
    }
}

impl From<Problem> for SandboxError {
    fn from(problem: Problem) -> Self {
        Self::Windows(problem)
    }
}

/// The SID that stands for writing in `root` (canonical): the same in every session, so the
/// entries are set once.
pub fn root_sid(root: &Path) -> String {
    let text = root.to_string_lossy().to_lowercase();
    let hash = Sha256::digest(text.as_bytes());
    let part = |at: usize| u32::from_be_bytes([hash[at], hash[at + 1], hash[at + 2], hash[at + 3]]);
    format!("{SID_PREFIX}{}-{}", part(0), part(4))
}

/// `sid` is one [`root_sid`] gives.
pub fn is_ours(sid: &str) -> bool {
    sid.starts_with(SID_PREFIX)
}

/// How a path inside a write root stays closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Nothing at or below it changes.
    Whole,
    /// It is not renamed or removed (what it holds may change): otherwise a command could put
    /// another directory in its place, with its own hooks or leading out of the project.
    Name,
}

/// What to set before a command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// Where commands may write.
    pub roots: Vec<PathBuf>,
    /// Directories to make, so that they can be closed.
    pub make: Vec<PathBuf>,
    /// What stays closed inside the roots.
    pub protected: Vec<(PathBuf, Closed)>,
    /// Directories outside the roots that keep what is in them, and their own names
    /// ([`SandboxPolicy::delete_deny`]).
    pub kept: Vec<PathBuf>,
}

impl Plan {
    /// The roots that contain `path`: closing it needs an entry for the SID of each.
    pub fn roots_of<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = &'a PathBuf> {
        self.roots.iter().filter(move |root| path.starts_with(root))
    }

    fn protect(&mut self, path: PathBuf, how: Closed) {
        let inside = self.roots.iter().any(|root| path.starts_with(root));
        if inside && !self.protected.contains(&(path.clone(), how)) {
            self.protected.push((path, how));
        }
    }

    /// Keeps the names of the directories between a write root and `path`: with one of them renamed,
    /// something else could stand at `path`.
    fn keep_way(&mut self, path: &Path) {
        let below_a_root = |dir: &Path| {
            let mut roots = self.roots.iter();
            roots.any(|root| dir != root && dir.starts_with(root))
        };
        let way = path.ancestors().skip(1);
        let way: Vec<PathBuf> = way
            .take_while(|dir| below_a_root(dir))
            .map(Path::to_path_buf)
            .collect();
        for dir in way {
            self.protect(dir, Closed::Name);
        }
    }

    /// Keeps the names of the write roots inside other ones, and the way to them.
    fn keep_nested_roots(&mut self) {
        for root in self.roots.clone() {
            if self.roots_of(&root).count() > 1 {
                self.keep_way(&root);
                self.protect(root, Closed::Name);
            }
        }
    }

    /// Closes `path` when it exists. One that does not exist cannot be closed: a command can make it
    /// ([`super::bwrap::repo_watch`] takes the worst of these away after the command).
    fn close(&mut self, path: PathBuf) -> Result<(), SandboxError> {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => Err(Problem::Link(path).into()),
            Ok(_) => {
                self.protect(path, Closed::Whole);
                Ok(())
            }
            Err(_) => Ok(()),
        }
    }
}

/// What to set for `policy`, or why commands cannot run. `never`: directories no write root may be
/// or contain, besides the ones the policy names (the home directory, the system's own). Looks at
/// the file system, changes nothing.
pub fn plan(
    policy: &SandboxPolicy,
    never: &[PathBuf],
    limits: ScanLimits,
) -> Result<Plan, SandboxError> {
    let mut plan = Plan::default();
    for root in &policy.git_roots {
        // A `writable` directory that is not there cannot be opened to commands.
        if !root.is_dir() {
            continue;
        }
        let root = unmoved(root)?;
        if !plan.roots.contains(&root) {
            check_root(policy, never, &root)?;
            plan.roots.push(root);
        }
    }
    plan.keep_nested_roots();
    for path in &policy.write_deny {
        if !policy.is_linked_setting(path) && fs::symlink_metadata(path).is_ok() {
            plan.close(path.clone())?;
            plan.keep_way(path);
        }
    }
    let entries = git_entries(&plan.roots, limits).map_err(|e| match e {
        SandboxError::GitSymlink(path) => Problem::Link(path).into(),
        other => other,
    })?;
    for entry in entries {
        protect_git(&mut plan, &entry)?;
    }
    plan.kept = kept(policy);
    Ok(plan)
}

/// The directories of [`SandboxPolicy::delete_deny`] that exist (a command cannot make the others),
/// each once: the config and the data directory are the same one by default.
fn kept(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in &policy.delete_deny {
        if let Ok(dir) = fs::canonicalize(dir)
            && dir.is_dir()
            && !out.contains(&dir)
        {
            out.push(dir);
        }
    }
    out
}

/// `root` (canonical when the session started), if it is still where it was: a command may have put
/// a link on the way to a write root inside another one, and we would open what the link leads to.
fn unmoved(root: &Path) -> Result<PathBuf, SandboxError> {
    // A directory made after the start is known without the prefix.
    match fs::canonicalize(root) {
        Ok(now) if plain(&now) == plain(root) => Ok(now),
        _ => Err(Problem::Moved(root.to_path_buf()).into()),
    }
}

/// `path` without the `\\?\` that `canonicalize` adds.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

/// Where `path`, a directory in `project` by its name, leads to when that is outside the project: a
/// link or junction stands in its place or on the way to it. A command of an earlier session may
/// have put it there, so what it leads to is not opened. `None`: there is nothing of the kind.
pub fn leads_out(project: &Path, path: &Path) -> Option<PathBuf> {
    // On Windows this also takes `..` out.
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let project = real_path(project);
    let target = real_path(&path);
    let in_project = |dir: &Path| fs::canonicalize(dir).is_ok_and(|dir| dir.starts_with(&project));
    let leads_out = !target.starts_with(&project) && path.ancestors().any(in_project);
    leads_out.then_some(target)
}

/// Where `path` leads to out of the first of `roots` it lies in by its name ([`leads_out`]): commands
/// write in the other `writable` directories as in the project.
pub fn leads_out_of(roots: &[PathBuf], path: &Path) -> Option<PathBuf> {
    roots.iter().find_map(|root| leads_out(root, path))
}

/// `path` with the part of it that exists made canonical: a path that is not there yet can be
/// compared with the write roots too.
pub fn real_path(path: &Path) -> PathBuf {
    let real = |dir: &Path| {
        let real = fs::canonicalize(dir).ok()?;
        let rest = path.strip_prefix(dir).ok()?;
        // Joined with an empty rest it would end with a separator.
        Some(if rest.as_os_str().is_empty() {
            real
        } else {
            real.join(rest)
        })
    };
    let found = path.ancestors().find_map(real);
    found.unwrap_or_else(|| path.to_path_buf())
}

/// `root` can be opened to commands: it is no drive, and holds nothing they must never write.
fn check_root(policy: &SandboxPolicy, never: &[PathBuf], root: &Path) -> Result<(), SandboxError> {
    if root.parent().is_none() {
        return Err(Problem::Drive(root.to_path_buf()).into());
    }
    // The settings of the project and of the directories added to it are closed one by one.
    let elsewhere = policy
        .write_deny
        .iter()
        .filter(|path| policy.setting_root(path).is_none());
    let mut closed = never
        .iter()
        .chain(&policy.read_deny)
        .chain(&policy.home_write_deny)
        .chain(elsewhere);
    match closed.find(|path| path.starts_with(root)) {
        Some(path) => Err(Problem::Contains {
            root: root.to_path_buf(),
            path: path.clone(),
        }
        .into()),
        None => Ok(()),
    }
}

/// Closes what [`GIT_WRITE_DENY`] names in the git directory `entry`, its own name and the way to
/// it; a `gitdir:` file as a whole.
fn protect_git(plan: &mut Plan, entry: &Path) -> Result<(), SandboxError> {
    plan.keep_way(entry);
    if !entry.is_dir() {
        return plan.close(entry.to_path_buf());
    }
    plan.protect(entry.to_path_buf(), Closed::Name);
    let hooks = entry.join(HOOKS);
    let is_repository = entry.join("HEAD").exists();
    if is_repository && fs::symlink_metadata(&hooks).is_err() && plan.roots_of(entry).count() > 0 {
        plan.make.push(hooks.clone());
        plan.protect(hooks, Closed::Whole);
    }
    for name in GIT_WRITE_DENY {
        let path = entry.join(name);
        let parent = path.parent().filter(|dir| *dir != entry && dir.is_dir());
        if let Some(dir) = parent {
            plan.protect(dir.to_path_buf(), Closed::Name);
        }
        if plan.roots_of(&path).next().is_some() {
            plan.close(path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
