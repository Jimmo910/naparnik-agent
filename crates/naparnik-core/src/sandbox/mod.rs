//! The OS sandbox of commands (`run_command` and the checks after edits; `docs/ARCHITECTURE.md`
//! §3.2 "Песочница команд").
//!
//! - [`SandboxPolicy`] (in [`policy`]): plain data, the same on every OS, built once per session
//!   by [`SandboxPolicy::build`] from the settings and the program's directories.
//! - [`SandboxBackend`]: turns the policy and a command's argument list into the argument list to
//!   start instead (macOS `sandbox-exec`, Linux `bwrap`). [`platform_backend`] picks the one of
//!   this OS: [`seatbelt::SeatbeltBackend`] on macOS, [`bwrap::BwrapBackend`] on Linux,
//!   [`UnavailableBackend`] elsewhere. The one of Windows ([`windows`], off by default) lives in
//!   `naparnik_tools::command`, next to the Windows calls it needs.
//! - [`ProbeRunner`]: runs a backend's probe command. The core starts no processes: the probe's
//!   argument list and the reading of its result live in the backend, the run itself in the
//!   process owner (`naparnik_tools::command::SystemProbeRunner`), injected into
//!   [`CommandSandbox::new`].
//! - [`CommandSandbox`]: the session's sandbox (settings mode + backend + probe result + policy),
//!   shared by every spawn through [`crate::tool::ToolContext::sandbox`]. [`CommandSandbox::prepare`]
//!   decides per command: wrapped argv / as before (with one warning per session in `auto` mode
//!   when the backend is unavailable) / refused.
//!
//! Plugging a backend in: implement [`SandboxBackend`] (in a module next to this one), return it
//! from [`platform_backend`] for its OS, add its denial markers through
//! [`SandboxBackend::denial_markers`] if [`DENIAL_MARKERS`] lacks them.

pub mod bwrap;
pub mod git;
pub mod git_config;
pub mod listing;
pub mod loader_env;
pub mod policy;
pub mod scan_cache;
pub mod seatbelt;
mod seen;
mod watch;
pub mod windows;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};

pub use policy::{
    APPDATA_SECRETS, HIDDEN_ENV, HIDDEN_ENV_PREFIXES, HIDDEN_ENV_SUFFIXES, HOME_SECRETS,
    HOME_WRITE_DENY, LOCALAPPDATA_SECRETS, PROJECT_WRITE_DENY, PolicyInputs, SandboxPolicy,
    ScanLimits, WINDOWS_PROFILE_SECRETS, WindowsDirs, is_hidden_env, root_covers_home,
};
pub use scan_cache::{ProjectScan, SecretsCache};
pub use seen::{PreambleSandbox, Reads};
pub use watch::{BackgroundWatch, CommandWatch, SandboxNotice};

use crate::config::{Dirs, SandboxMode};
use crate::{model_text, text};

/// Output fragments that suggest a command was stopped by the sandbox (both backends report
/// denials as ordinary OS errors). Backends may add their own ([`SandboxBackend::denial_markers`]).
pub const DENIAL_MARKERS: &[&str] = &[
    "Operation not permitted",
    "Permission denied",
    "Read-only file system",
    "Network is unreachable",
    "Temporary failure in name resolution",
    "Could not resolve host",
];

/// Whether a backend works here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    Available,
    /// Why not, for the user (Russian, one line).
    Unavailable(String),
}

/// Why a command cannot be started in the sandbox. A backend returns it from
/// [`SandboxBackend::wrap`] when it cannot express the policy safely; the command is then
/// refused, never run with a weaker policy.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SandboxError {
    /// The backend does not work here.
    #[error("{0}")]
    Unavailable(String),
    /// A path the backend cannot pass or escape safely (quotes, newlines, not UTF-8, ...).
    #[error("{}: {}", text::SANDBOX_UNSAFE_PATH, .0.display())]
    UnsafePath(PathBuf),
    /// The sandbox needs a complete directory listing.
    #[error("{}: {}", text::SANDBOX_SCAN_DIRECTORY, .0.display())]
    ScanDirectory(PathBuf),
    /// [`SandboxPolicy::project_secrets`] found more secret files than allowed.
    #[error("{}: {limit}", text::SANDBOX_TOO_MANY_SECRETS)]
    TooManySecrets { limit: usize },
    /// [`SandboxPolicy::project_secrets`] looked at more entries than allowed (the message says
    /// what the user can do).
    #[error("{}", text::sandbox_too_many_entries(*limit))]
    TooManyEntries { limit: usize },
    /// More directories holding a file named `HEAD` outside `.git` than allowed (Seatbelt: each
    /// gets rules of its own).
    #[error("{}", text::sandbox_too_many_head_dirs(*limit))]
    TooManyHeadDirs { limit: usize },
    /// The backend would need more mounts than it allows (bwrap: [`bwrap::MAX_MOUNTS`]).
    #[error("{}", text::sandbox_too_many_mounts(*limit))]
    TooManyMounts { limit: usize },
    /// A protected path that existed when the session started is gone (bwrap: renamed or removed
    /// from outside the sandbox, [`bwrap::Baseline`]); commands are refused until it is back.
    #[error("{}", text::sandbox_protected_path_gone(.0))]
    ProtectedPathGone(PathBuf),
    /// A `.git` under the write roots is a symlink: bwrap can protect its target but not the
    /// link itself (it could be replaced by a repository of the command's own).
    #[error("{}", git::text::symlink(.0))]
    GitSymlink(PathBuf),
    /// A `.git` file or a `commondir` is not a regular file the program can read, or is too large:
    /// which directory git takes from it is not known, so it cannot be protected.
    #[error("{}", git::text::path_file(.0))]
    GitPathFile(PathBuf),
    /// A symlink inside a write root lies on the way to a path bwrap protects at its target only
    /// ([`SandboxPolicy::symlink_free`]: the program's own directories, the home's profiles and
    /// secrets); a command could replace the link.
    #[error("{}", text::sandbox_protected_symlink(.0))]
    ProtectedSymlink(PathBuf),
    /// The session's private `/tmp` (bwrap) cannot be made in `dir`, or is no longer the
    /// directory the session made.
    #[error("{}", text::sandbox_private_tmp(dir, problem))]
    PrivateTmp {
        dir: PathBuf,
        problem: bwrap::TmpProblem,
    },
    /// A write root is the root of the file system: commands could write everywhere, and
    /// bwrap's bind of it would cover the sandbox's own `/proc` and `/dev`.
    #[error("{}", text::SANDBOX_ROOT_WRITE_ROOT)]
    RootWriteRoot,
    /// bwrap has no socket filter for this processor ([`bwrap::seccomp`]), and without the network
    /// no command runs without one.
    #[error("{}", text::sandbox_no_socket_filter(.0))]
    NoSocketFilter(String),
    /// bwrap starts here, but not with its socket filter ([`bwrap::seccomp`]; a kernel without
    /// seccomp filters): why, as the probe of the session's start said it.
    #[error("{}", text::sandbox_socket_filter_fails(.0))]
    SocketFilterFails(String),
    /// bwrap starts here, but not with the narrow view of the file system ([`bwrap::view`]): why, as
    /// the probe of the session's start said it.
    #[error("{}", bwrap::view::text::view_fails(.0))]
    ViewFails(String),
    /// A trial start at the session's start (bwrap with the whole file system, or `sandbox-exec`)
    /// did not end in time: why. Nobody knows whether the sandbox works here.
    #[error("{}", text::sandbox_start_hangs(.0))]
    StartHangs(String),
    /// The Windows sandbox cannot be set up.
    #[error("{0}")]
    Windows(windows::Problem),
    /// Anything else the backend needs to say (Russian, one line).
    #[error("{0}")]
    Other(String),
}

impl SandboxError {
    /// The reason in a tool result (English; the [`fmt::Display`] form is the Russian one for
    /// the screen). The free-form Russian details of `Unavailable` and `Other` stay on the
    /// screen and in `naparnik doctor`.
    pub fn model(&self) -> String {
        match self {
            Self::Unavailable(_) => model_text::SANDBOX_UNAVAILABLE.to_owned(),
            Self::ScanDirectory(_) => model_text::SANDBOX_SCAN_DIRECTORY.to_owned(),
            Self::UnsafePath(path) => {
                format!("{}: {}", model_text::SANDBOX_UNSAFE_PATH, path.display())
            }
            Self::TooManySecrets { limit } => model_text::sandbox_too_many_secrets(*limit),
            Self::TooManyEntries { limit } => model_text::sandbox_too_many_entries(*limit),
            Self::TooManyMounts { limit } => model_text::sandbox_too_many_mounts(*limit),
            Self::TooManyHeadDirs { limit } => model_text::sandbox_too_many_head_dirs(*limit),
            Self::ProtectedPathGone(path) => model_text::sandbox_protected_path_gone(path),
            Self::GitSymlink(path) => model_text::sandbox_git_symlink(path),
            Self::GitPathFile(path) => model_text::sandbox_git_path_file(path),
            Self::ProtectedSymlink(path) => model_text::sandbox_protected_symlink(path),
            Self::PrivateTmp { dir, problem } => model_text::sandbox_private_tmp(dir, problem),
            Self::RootWriteRoot => model_text::SANDBOX_ROOT_WRITE_ROOT.to_owned(),
            Self::NoSocketFilter(_) => model_text::SANDBOX_NO_SOCKET_FILTER.to_owned(),
            Self::SocketFilterFails(_) => model_text::SANDBOX_SOCKET_FILTER_FAILS.to_owned(),
            Self::ViewFails(_) => bwrap::view::model_text::VIEW_FAILS.to_owned(),
            Self::StartHangs(_) => model_text::SANDBOX_START_HANGS.to_owned(),
            Self::Windows(problem) => problem.model(),
            Self::Other(_) => model_text::SANDBOX_OTHER.to_owned(),
        }
    }
}

/// What a finished probe command returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOutput {
    /// It exited with success.
    pub success: bool,
    /// The exit status as the OS describes it (`exit status: 1`).
    pub status: String,
    /// Its error output (lossy UTF-8).
    pub stderr: String,
}

/// Runs a probe command: `argv` (a program and its arguments, not empty) with stdin and stdout
/// closed, its stderr captured, until it exits.
pub trait ProbeRunner {
    /// The result, or why the program could not be started.
    fn run(&self, argv: &[String]) -> io::Result<ProbeOutput>;
}

/// An OS sandbox mechanism.
pub trait SandboxBackend: Send + Sync + fmt::Debug {
    /// Short name for the status line (`seatbelt`, `bwrap`).
    fn name(&self) -> &'static str;

    /// Whether it works here (e.g. a trivial command under it succeeds, started by `runner`).
    /// Called once per session, when the session's [`CommandSandbox`] is made.
    fn probe(&self, runner: &dyn ProbeRunner) -> Availability;

    /// Whether it works here for the session's `policy` (what [`CommandSandbox::new`] calls). By
    /// default [`Self::probe`]; a backend whose wrapping the OS may reject for a given policy (a
    /// generated profile) checks that here as well.
    fn probe_policy(&self, _policy: &SandboxPolicy, runner: &dyn ProbeRunner) -> Availability {
        self.probe(runner)
    }

    /// The argument list to start instead of `argv` (a program and its arguments, not empty:
    /// `sh -c <command>` for `run_command`, the check's own list for checks), so that it runs
    /// under `policy`. Called for every command; may look at the file system (bwrap: the
    /// existing secret files, [`SandboxPolicy::project_secrets`]).
    fn wrap(&self, policy: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError>;

    /// What [`Self::wrap`] returns must start without the variable `name`: it would act on the
    /// programs that set the sandbox up (bwrap: [`loader_env`]). By default none is such.
    fn keeps_from_launcher(&self, _name: &str) -> bool {
        false
    }

    /// Variables to start what [`Self::wrap`] returns with, besides the inherited ones: the values of
    /// [`Self::keeps_from_launcher`] for the command inside. By default none.
    fn launcher_env(&self, _policy: &SandboxPolicy) -> Vec<(String, OsString)> {
        Vec::new()
    }

    /// Whether `policy` can be applied at all before any command is wrapped (a refusal every
    /// command would get: a write root of `/`, a symlink bwrap cannot protect); for
    /// `naparnik doctor`. By default nothing is wrong.
    fn preflight(&self, _policy: &SandboxPolicy) -> Result<(), SandboxError> {
        Ok(())
    }

    /// One more line about the backend for `naparnik doctor`, after the probe. By default none.
    fn detail(&self) -> Option<String> {
        None
    }

    /// What of the working sandbox the user is told at the start of a session, after the probe.
    /// By default nothing.
    fn start_warning(&self) -> Option<String> {
        None
    }

    /// Extra output fragments that mark a denial by this backend (see [`DENIAL_MARKERS`]).
    fn denial_markers(&self) -> &'static [&'static str] {
        &[]
    }

    /// It restricts writing alone ([`windows`]): commands have the network and read whatever the
    /// user can. By default no: such a sandbox never stands in for a full one
    /// ([`CommandSandbox::is_isolating`]).
    fn writes_only(&self) -> bool {
        false
    }

    /// Directories a command sees otherwise than the program does, or that lead to files by other
    /// names, besides [`SandboxPolicy::read_deny`]. By default none.
    fn other_view(&self) -> &'static [&'static str] {
        &[]
    }

    /// The places of the file system (canonical) a command of `policy` sees, where it sees only
    /// these ([`bwrap::view`]); `/` among them: all of it. By default `None`: everything.
    fn view(&self, _policy: &SandboxPolicy) -> Option<Vec<PathBuf>> {
        None
    }

    /// What the user must know about the places of [`Self::view`]. By default nothing.
    fn view_warnings(&self, _policy: &SandboxPolicy) -> Vec<String> {
        Vec::new()
    }

    /// A directory of this session alone, by the path a command sees: commands may write to it, the
    /// next one finds what the last one left, and [`Self::close`] removes it. Asked after
    /// [`Self::wrap`]. By default none.
    fn session_dir(&self) -> Option<PathBuf> {
        None
    }

    /// The session ends: remove what the backend made for it (bwrap and Seatbelt: the session's
    /// temp directory). By default nothing.
    fn close(&self) {}

    /// A command [`Self::wrap`] wrapped is about to start (bwrap: the snapshot of its repository
    /// watch, [`bwrap::repo_watch`]). By default nothing.
    fn command_starts(&self, _policy: &SandboxPolicy) {}

    /// The command of the last [`Self::command_starts`] has ended: what the user and the model
    /// must know (bwrap: a git repository it created or changed whose settings run programs).
    /// By default nothing.
    fn command_ended(&self, _policy: &SandboxPolicy) -> Option<SandboxNotice> {
        None
    }

    /// A background command of the session starts (`true`) or has ended: what appears meanwhile
    /// may be the user's own work ([`bwrap::repo_watch`]). By default nothing.
    fn background(&self, _starts: bool) {}

    /// It is still at work for a command that was interrupted, maybe for minutes. By default no.
    fn is_busy(&self) -> bool {
        false
    }

    /// Files of the project may have changed in ways the backend's own bookkeeping does not see
    /// (the program's own edits, a command run outside the sandbox): bwrap forgets its cached
    /// secrets scan ([`SecretsCache`]). By default nothing.
    fn files_changed(&self) {}

    /// The session is to go on with `policy`, which has more write roots than before
    /// ([`CommandSandbox::add_root`]); `Err`: it cannot, and goes on with the old one. No command
    /// starts or ends meanwhile. By default like changed files.
    fn policy_changed(&self, _policy: &SandboxPolicy) -> Result<(), SandboxError> {
        self.files_changed();
        Ok(())
    }
}

/// The backend of an OS without a sandbox (and of every OS until its backend is plugged in).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnavailableBackend {
    /// Why, for the user.
    pub reason: String,
}

impl SandboxBackend for UnavailableBackend {
    fn name(&self) -> &'static str {
        text::SANDBOX_NO_BACKEND
    }

    fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
        Availability::Unavailable(self.reason.clone())
    }

    fn wrap(&self, _policy: &SandboxPolicy, _argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Err(SandboxError::Unavailable(self.reason.clone()))
    }
}

/// Creates the program's config and data directories (mode 0700 for the ones it makes) before
/// the session's policy is built: an existing directory is protected from the first command
/// (bwrap mounts only existing paths), a missing one could be created by a command, with a
/// `config.toml` of its choosing.
pub fn create_program_dirs(dirs: &Dirs) -> io::Result<()> {
    for dir in [&dirs.config, &dirs.data] {
        crate::session::create_private_dir(dir)?;
    }
    Ok(())
}

/// The user's home directory (for [`PolicyInputs::home`]).
pub fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
}

/// The user's Windows profile directories (the known folders); `None` on another system.
pub fn windows_dirs() -> Option<WindowsDirs> {
    let dirs = directories::BaseDirs::new().filter(|_| cfg!(windows))?;
    Some(WindowsDirs {
        profile: dirs.home_dir().to_path_buf(),
        appdata: dirs.data_dir().to_path_buf(),
        local_appdata: dirs.data_local_dir().to_path_buf(),
    })
}

/// The user's directory for documents (Windows: wherever it was moved to).
pub fn documents_dir() -> Option<PathBuf> {
    directories::UserDirs::new()?
        .document_dir()
        .map(Path::to_path_buf)
}

/// The backend of this OS: Seatbelt on macOS, bwrap on Linux (fixed locations, then `path`, the
/// value of `PATH`; never a program inside `untrusted`: the project root and the write roots of
/// [`SandboxPolicy::write_roots`]; masking `socket_masks` too without the network: the sockets
/// named by this process's environment, [`bwrap::masks::from_env`]; `own_program`, this program's
/// file, applies the second layer, [`bwrap::landlock`]; `loader_vars`, the variables of this
/// process's environment [`loader_env::is_loader_env`] names, reach only the commands); Windows: none
/// (the one of [`windows`] is made by `naparnik_tools::command` when it is switched on).
pub fn platform_backend(
    path: Option<&OsStr>,
    untrusted: &[PathBuf],
    socket_masks: Vec<PathBuf>,
    own_program: Option<PathBuf>,
    loader_vars: Vec<(String, OsString)>,
) -> Arc<dyn SandboxBackend> {
    if cfg!(target_os = "macos") {
        return Arc::new(seatbelt::SeatbeltBackend::default());
    }
    if cfg!(target_os = "linux") {
        let backend = bwrap::BwrapBackend::find(path, untrusted);
        let backend = backend.with_more_socket_masks(socket_masks);
        let backend = backend.with_loader_vars(loader_vars);
        return Arc::new(backend.with_landlock(own_program));
    }
    let reason = if cfg!(windows) {
        windows::SWITCHED_OFF
    } else {
        text::SANDBOX_NOT_BUILT_IN
    };
    Arc::new(UnavailableBackend {
        reason: reason.to_owned(),
    })
}

/// A runner for sandboxes that are never probed (`mode = "off"`): starts nothing.
struct NoProbe;

impl ProbeRunner for NoProbe {
    fn run(&self, _argv: &[String]) -> io::Result<ProbeOutput> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Up to `max` characters of a failed probe's reason: its error output after `clean`, or its exit
/// status when that is empty; `Err`: it did not start.
pub(crate) fn probe_failure(
    output: io::Result<ProbeOutput>,
    clean: fn(&str) -> String,
    max: usize,
) -> Result<(), String> {
    match output {
        Ok(out) if out.success => Ok(()),
        Ok(out) => {
            let why = clean(&out.stderr);
            if why.is_empty() {
                Err(out.status)
            } else {
                Err(why.chars().take(max).collect())
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

/// The sandbox state for the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxState {
    /// Commands run in the sandbox.
    Active,
    /// The settings want it but the backend does not work here (why).
    Unavailable(String),
    /// `[sandbox] mode = "off"`.
    Off,
}

/// What to start for one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prepared {
    /// This argument list (the command under the sandbox).
    Wrapped(Vec<String>),
    /// The command as before, without the sandbox; `warning`: tell the user (once per session,
    /// `auto` with an unavailable backend).
    Plain { warning: Option<String> },
    /// Do not start it.
    Refused(Refusal),
}

/// Why a command is not started: for the model (the tool result, English) and for the screen
/// (Russian).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub model: String,
    pub screen: String,
}

/// The sandbox of a session.
#[derive(Debug)]
pub struct CommandSandbox {
    mode: SandboxMode,
    backend: Arc<dyn SandboxBackend>,
    availability: Availability,
    /// Replaced as a whole by [`CommandSandbox::add_root`]. Locked for a moment only: who just reads
    /// it never waits for the backend.
    policy: RwLock<Arc<SandboxPolicy>>,
    /// Written while a change of the policy is in progress, for as long as the backend works for it:
    /// changes go one after another. The start and the end of a command wait for it
    /// ([`CommandSandbox::settled`]). With the old policy they could meet a backend that has half of
    /// the new one: its repository watch would take the repositories of the added directory for the
    /// command's own and rename them. The wait is no loss: the backend of Windows, the only slow
    /// one, serves one at a time anyway. Always taken before `policy`.
    changes: RwLock<()>,
    /// The "unavailable, running without isolation" warning was given.
    warned: AtomicBool,
    /// [`CommandSandbox::close`] was called.
    closed: AtomicBool,
}

impl CommandSandbox {
    /// The session's sandbox; probes `backend` for `policy` (through `runner`,
    /// [`SandboxBackend::probe_policy`]) unless `mode` is `off`.
    pub fn new(
        mode: SandboxMode,
        policy: SandboxPolicy,
        backend: Arc<dyn SandboxBackend>,
        runner: &dyn ProbeRunner,
    ) -> Self {
        let availability = if mode == SandboxMode::Off {
            Availability::Unavailable(String::new())
        } else {
            backend.probe_policy(&policy, runner)
        };
        Self {
            mode,
            backend,
            availability,
            policy: RwLock::new(Arc::new(policy)),
            changes: RwLock::new(()),
            warned: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        }
    }

    /// No sandbox (`mode = "off"`; the default of contexts made in tests).
    pub fn off() -> Self {
        Self::new(
            SandboxMode::Off,
            SandboxPolicy::default(),
            Arc::new(UnavailableBackend {
                reason: String::new(),
            }),
            &NoProbe,
        )
    }

    pub fn mode(&self) -> SandboxMode {
        self.mode
    }

    /// The policy in force. While [`Self::add_root`] is at work that is the old one: this does not
    /// wait.
    pub fn policy(&self) -> Arc<SandboxPolicy> {
        Arc::clone(&self.policy.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Waits for a change of the policy in progress; none begins while the guard is held.
    fn settled(&self) -> RwLockReadGuard<'_, ()> {
        self.changes.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Commands may write to `dir` too, under the rules of the project
    /// ([`SandboxPolicy::add_root`]). Takes as long as the backend needs, on Windows maybe minutes.
    /// `Err`: the backend cannot do it, and the policy stays as it was.
    pub fn add_root(&self, dir: &Path, home: Option<&Path>) -> Result<(), SandboxError> {
        let _change = self.changes.write().unwrap_or_else(PoisonError::into_inner);
        let mut next = SandboxPolicy::clone(&self.policy());
        next.add_root(dir, home);
        self.backend.policy_changed(&next)?;
        *self.policy.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(next);
        Ok(())
    }

    pub fn backend_name(&self) -> &'static str {
        self.backend.name()
    }

    pub fn state(&self) -> SandboxState {
        match (&self.availability, self.mode) {
            (_, SandboxMode::Off) => SandboxState::Off,
            (Availability::Available, _) => SandboxState::Active,
            (Availability::Unavailable(why), _) => SandboxState::Unavailable(why.clone()),
        }
    }

    /// Commands run in the sandbox.
    pub fn is_active(&self) -> bool {
        self.state() == SandboxState::Active
    }

    /// Commands run in a sandbox that also keeps them from the network and from the user's
    /// secrets. What rests on that (agents without questions "in the sandbox") asks this, not
    /// [`Self::is_active`].
    pub fn is_isolating(&self) -> bool {
        self.is_active() && !self.writes_only()
    }

    /// See [`SandboxBackend::writes_only`].
    pub fn writes_only(&self) -> bool {
        self.backend.writes_only()
    }

    /// The status line of `doctor` and `/status`: backend, state and, only while the sandbox
    /// works, its network rule (without isolation a command has the network anyway).
    pub fn status_line(&self) -> String {
        format!("{}: {}", text::SANDBOX_LABEL, self.status())
    }

    /// What the sandbox is for, in a line.
    pub const PURPOSE: &str = text::SANDBOX_PURPOSE;

    /// [`Self::status_line`] without its label.
    pub fn status(&self) -> String {
        let state = match self.state() {
            SandboxState::Active if self.writes_only() => windows::STATE.to_owned(),
            SandboxState::Active => {
                let network = if self.policy().network {
                    text::SANDBOX_NETWORK_ON
                } else {
                    text::SANDBOX_NETWORK_OFF
                };
                format!("{}, {network}", text::SANDBOX_STATE_ACTIVE)
            }
            SandboxState::Unavailable(why) => {
                let then = if self.mode == SandboxMode::Required {
                    text::SANDBOX_THEN_REFUSED
                } else {
                    text::SANDBOX_THEN_PLAIN
                };
                format!("{} ({why}; {then})", text::SANDBOX_STATE_UNAVAILABLE)
            }
            SandboxState::Off => text::SANDBOX_STATE_OFF.to_owned(),
        };
        format!("{}, {state}", self.backend.name())
    }

    /// What to start for `argv` (a program and its arguments, not empty).
    pub fn prepare(&self, argv: &[String]) -> Prepared {
        match self.state() {
            SandboxState::Off => Prepared::Plain { warning: None },
            SandboxState::Active => self.wrapped(argv),
            SandboxState::Unavailable(why) if self.mode == SandboxMode::Required => {
                Prepared::Refused(Refusal {
                    model: model_text::SANDBOX_REQUIRED_UNAVAILABLE.to_owned(),
                    screen: format!("{}: {why}", text::SANDBOX_REQUIRED_UNAVAILABLE),
                })
            }
            SandboxState::Unavailable(why) => {
                let first = !self.warned.swap(true, Ordering::Relaxed);
                Prepared::Plain {
                    warning: first.then(|| format!("{}: {why}", text::SANDBOX_AUTO_UNAVAILABLE)),
                }
            }
        }
    }

    /// `argv` under the sandbox. The session may have ended while the backend worked for an
    /// interrupted command: what it has made since then goes too.
    fn wrapped(&self, argv: &[String]) -> Prepared {
        let settled = self.settled();
        let policy = self.policy();
        // Not held while the backend works: on Windows a change would wait for that, maybe for minutes.
        drop(settled);
        let wrapped = self.backend.wrap(&policy, argv);
        if self.closed.load(Ordering::SeqCst) {
            self.backend.close();
            return Prepared::Refused(Refusal {
                model: model_text::SANDBOX_CLOSED.to_owned(),
                screen: text::SANDBOX_CLOSED.to_owned(),
            });
        }
        match wrapped {
            Ok(wrapped) => Prepared::Wrapped(wrapped),
            Err(e) => Prepared::Refused(Refusal {
                model: format!("{}: {}", model_text::SANDBOX_REFUSED, e.model()),
                screen: format!("{}: {e}", text::SANDBOX_REFUSED),
            }),
        }
    }

    /// What [`Self::prepare`] wrapped must not inherit the variable `name`: the policy hides it
    /// from commands ([`SandboxPolicy::hides_env`]), or it stays away from the launcher
    /// ([`SandboxBackend::keeps_from_launcher`]).
    pub fn hides_env(&self, name: &str) -> bool {
        self.policy().hides_env(name) || self.backend.keeps_from_launcher(name)
    }

    /// Variables to start what [`Self::prepare`] wrapped with, set after those of
    /// [`Self::hides_env`] are removed ([`SandboxBackend::launcher_env`]).
    pub fn launcher_env(&self) -> Vec<(String, OsString)> {
        self.backend.launcher_env(&self.policy())
    }

    /// More about the working sandbox, as a line for `naparnik doctor` ([`SandboxBackend::detail`]).
    pub fn detail(&self) -> Option<String> {
        self.is_active().then(|| self.backend.detail()).flatten()
    }

    /// The refusal every command would get now while the sandbox is active
    /// ([`SandboxBackend::preflight`]), as a line for `naparnik doctor`.
    pub fn problem(&self) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        let err = self.backend.preflight(&self.policy()).err()?;
        Some(err.refuses_line())
    }

    /// See [`SandboxBackend::session_dir`].
    pub fn session_dir(&self) -> Option<PathBuf> {
        self.backend.session_dir()
    }

    /// The session ends: the backend removes what it made for it ([`SandboxBackend::close`]).
    /// Also called when the process leaves at once (`exec`, second Ctrl+C), where nothing is
    /// dropped. No command starts in it after that.
    pub fn close(&self) {
        // Before the backend: see [`Self::wrapped`].
        self.closed.store(true, Ordering::SeqCst);
        self.backend.close();
    }

    /// Files of the project changed outside the sandbox's sight (the program's own edits, a
    /// command approved to run without the sandbox): see [`SandboxBackend::files_changed`].
    pub fn files_changed(&self) {
        self.backend.files_changed();
    }

    /// The refusal a trial start of the session left behind: it did not end in time, or bwrap does
    /// not start with its view or its socket filter, or has no filter for this processor. A
    /// [`Self::writes_only`] sandbox has no such start, and its preflight walks the project.
    fn trial_refusal(&self) -> Option<SandboxError> {
        if self.writes_only() {
            return None;
        }
        let err = self.backend.preflight(&self.policy()).err()?;
        let trial = matches!(
            err,
            SandboxError::StartHangs(_)
                | SandboxError::ViewFails(_)
                | SandboxError::SocketFilterFails(_)
                | SandboxError::NoSocketFilter(_)
        );
        trial.then_some(err)
    }

    /// Warnings for the start of a session: the `writable` directories that are not opened
    /// ([`SandboxPolicy::led_out`]), the backend's own ([`SandboxBackend::start_warning`]) and a
    /// trial start that left every command refused.
    pub fn start_warnings(&self) -> Vec<String> {
        if !self.is_active() {
            return Vec::new();
        }
        let (policy, trial) = (self.policy(), self.trial_refusal());
        let led_out = policy.led_out.iter();
        led_out
            .map(|(path, target)| windows::led_out(path, target))
            .chain(self.backend.start_warning())
            .chain(trial.as_ref().map(SandboxError::refuses_line))
            .collect()
    }

    /// What to tell the user when [`Self::prepare`] takes long; `None`: nothing useful to say.
    pub fn slow_text(&self) -> Option<&'static str> {
        self.writes_only().then_some(windows::SLOW)
    }

    /// Why no directory can be added now ([`Self::add_root`] would wait); `None`: it can.
    pub fn busy_text(&self) -> Option<&'static str> {
        (self.is_active() && self.backend.is_busy()).then_some(windows::BUSY)
    }

    /// What to tell the user when the `output` of a failed sandboxed command shows a known
    /// limitation of the sandbox (Windows: the shell of Git does not start there).
    pub fn limitation(&self, output: &str) -> Option<&'static str> {
        (self.writes_only() && windows::shell_refused(output)).then_some(windows::SHELL_REFUSED)
    }

    /// The hint line for the model when the output of a failed sandboxed command looks like a
    /// sandbox denial ([`DENIAL_MARKERS`] and the backend's own). `asks`: an unsandboxed call is
    /// put to the user (false while confirmations are off). Under bwrap, which makes an existing
    /// .git read-only as a whole, output that names `.git` gets the hint that git commands which
    /// write the repository need `unsandboxed: true`. Seatbelt explains the directory rules or,
    /// for git errors, which commands need to run without the sandbox.
    pub fn denial_hint(&self, output: &str, asks: bool) -> Option<String> {
        let denied = DENIAL_MARKERS
            .iter()
            .chain(self.backend.denial_markers())
            .any(|marker| output.contains(marker));
        let name = self.backend.name();
        let git = name == bwrap::NAME && output.contains(".git");
        denied.then(|| {
            if self.writes_only() {
                windows::denial_hint(output, asks)
            } else if name == seatbelt::NAME {
                model_text::denial_hint_seatbelt(seatbelt::git_denial(output), asks)
            } else {
                model_text::denial_hint(git, asks)
            }
        })
    }
}

#[cfg(test)]
mod tests;
